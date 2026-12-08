//! TMDB movies (owner T2; T6 adds aliases, T3 adds movie search helpers).
//!
//! Response fields are optional or defaulted wherever TMDB may send `null`:
//! a decode error fails the whole batch (outage rule).

use scryer_application::{
    AppResult, ContentCertification, ContentRating, MovieMetadata, MovieTitleRef,
};
use scryer_domain::{ExternalId, TitleCredit, TitleExternalRating, TitleRatingSummary};

use super::http::Fetched;
use super::lang::{iso639_2, tmdb_language};
use super::release_dates::{TmdbCountryReleases, bucket_release_dates};
use super::{DirectId, DirectMetadataGateway, Target};

const TMDB_IMAGE_BASE: &str = "https://image.tmdb.org/t/p/original";
const MOVIE_APPENDS: &str = "alternative_titles,translations,release_dates,external_ids,credits";
const CAST_LIMIT: usize = 20;

#[derive(serde::Deserialize)]
struct TmdbMovie {
    id: i64,
    #[serde(default)]
    imdb_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    original_language: Option<String>,
    #[serde(default)]
    runtime: Option<i32>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    popularity: Option<f64>,
    #[serde(default)]
    production_companies: Option<Vec<TmdbNamed>>,
    #[serde(default)]
    genres: Option<Vec<TmdbNamed>>,
    #[serde(default)]
    poster_path: Option<String>,
    #[serde(default)]
    backdrop_path: Option<String>,
    #[serde(default)]
    vote_average: Option<f64>,
    #[serde(default)]
    vote_count: Option<i64>,
    #[serde(default)]
    release_dates: Option<TmdbReleaseDates>,
    #[serde(default)]
    external_ids: Option<TmdbMovieExternalIds>,
    #[serde(default)]
    credits: Option<TmdbCredits>,
}

#[derive(serde::Deserialize)]
struct TmdbNamed {
    #[serde(default)]
    name: Option<String>,
}

#[derive(serde::Deserialize)]
struct TmdbReleaseDates {
    #[serde(default)]
    results: Vec<TmdbCountryReleases>,
}

#[derive(serde::Deserialize)]
struct TmdbMovieExternalIds {
    #[serde(default)]
    imdb_id: Option<String>,
}

#[derive(serde::Deserialize)]
struct TmdbCredits {
    #[serde(default)]
    cast: Vec<TmdbCastMember>,
    #[serde(default)]
    crew: Vec<TmdbCrewMember>,
}

#[derive(serde::Deserialize)]
struct TmdbCastMember {
    id: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    profile_path: Option<String>,
    #[serde(default)]
    character: Option<String>,
    #[serde(default)]
    order: Option<i32>,
}

#[derive(serde::Deserialize)]
struct TmdbCrewMember {
    id: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    profile_path: Option<String>,
    #[serde(default)]
    job: Option<String>,
}

#[derive(serde::Deserialize)]
struct TmdbFind {
    #[serde(default)]
    movie_results: Vec<TmdbFindResult>,
}

#[derive(serde::Deserialize)]
struct TmdbFindResult {
    id: i64,
}

/// `https://image.tmdb.org/t/p/original{path}`; `None` for a null or blank path.
pub(super) fn tmdb_image_url(path: Option<&str>) -> Option<String> {
    path.map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| format!("{TMDB_IMAGE_BASE}{path}"))
}

fn text(value: Option<String>) -> String {
    value
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

/// An IMDb id safe to put in a URL path; anything else is no id.
fn imdb_path_id(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())).then_some(value)
}

fn credit(
    kind: &str,
    id: i64,
    name: Option<String>,
    original_name: Option<String>,
    profile_path: Option<&str>,
    character: String,
    billing_order: i32,
) -> TitleCredit {
    TitleCredit {
        kind: kind.to_string(),
        person_id: id.to_string(),
        person_name: text(name),
        person_original_name: text(original_name),
        person_image_url: tmdb_image_url(profile_path).unwrap_or_default(),
        person_source: "tmdb".to_string(),
        person_external_id: id.to_string(),
        character_name: character,
        language: String::new(),
        billing_order,
        episode_count: None,
    }
}

/// Cast first 20 as `actor`, then crew Directors and Writers, in the kinds the app reads (`nfo.rs`).
fn movie_credits(credits: Option<TmdbCredits>) -> Vec<TitleCredit> {
    let Some(credits) = credits else {
        return vec![];
    };
    let mut out = credits
        .cast
        .into_iter()
        .take(CAST_LIMIT)
        .enumerate()
        .map(|(position, member)| {
            credit(
                "actor",
                member.id,
                member.name,
                member.original_name,
                member.profile_path.as_deref(),
                text(member.character),
                member.order.unwrap_or(position as i32),
            )
        })
        .collect::<Vec<_>>();
    for (position, member) in credits.crew.into_iter().enumerate() {
        let kind = match member.job.as_deref().map(str::trim) {
            Some("Director") => "director",
            Some("Writer") => "writer",
            _ => continue,
        };
        out.push(credit(
            kind,
            member.id,
            member.name,
            member.original_name,
            member.profile_path.as_deref(),
            String::new(),
            position as i32,
        ));
    }
    out
}

/// One row per country with at least one non-empty certification.
fn movie_content_ratings(results: &[TmdbCountryReleases]) -> Vec<ContentRating> {
    results
        .iter()
        .filter_map(|country| {
            let mut certifications: Vec<ContentCertification> = Vec::new();
            for release in &country.release_dates {
                let value = release.certification.trim();
                if value.is_empty()
                    || certifications.iter().any(|known| {
                        known.value == value && known.release_type == Some(release.kind)
                    })
                {
                    continue;
                }
                certifications.push(ContentCertification {
                    value: value.to_string(),
                    source: "tmdb".to_string(),
                    release_type: Some(release.kind),
                });
            }
            (!certifications.is_empty()).then(|| ContentRating {
                country: country.iso_3166_1.trim().to_string(),
                certifications,
                age_rating: None,
                age_rating_source: None,
            })
        })
        .collect()
}

/// TMDB's vote on its own 0-10 scale; nothing when nobody voted.
fn movie_ratings(average: Option<f64>, count: Option<i64>) -> TitleRatingSummary {
    let (Some(average), Some(count)) = (average.filter(|value| value.is_finite()), count) else {
        return TitleRatingSummary::default();
    };
    if count <= 0 {
        return TitleRatingSummary::default();
    }
    TitleRatingSummary {
        rating: Some(average),
        rating_sources: vec!["tmdb".to_string()],
        external_ratings: vec![TitleExternalRating {
            source: "tmdb".to_string(),
            value: Some(average),
            score: None,
            normalized: average,
            votes: i32::try_from(count).ok(),
            url: String::new(),
        }],
    }
}

fn movie_metadata(movie: TmdbMovie, market: &str) -> MovieMetadata {
    let imdb_id = movie
        .imdb_id
        .or(movie.external_ids.and_then(|ids| ids.imdb_id))
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let release_date = text(movie.release_date);
    let release_results = movie
        .release_dates
        .map(|dates| dates.results)
        .unwrap_or_default();
    let mut external_ids = vec![ExternalId::with_kind("tmdb", "movie", movie.id.to_string())];
    if !imdb_id.is_empty() {
        external_ids.push(ExternalId::with_kind("imdb", "movie", imdb_id.clone()));
    }
    let vote_average = movie.vote_average.filter(|value| value.is_finite());
    MovieMetadata {
        external_ids,
        primary_source: "tmdb".to_string(),
        tvdb_id: None,
        tmdb_id: Some(movie.id),
        imdb_id,
        name: text(movie.title),
        year: release_date
            .get(..4)
            .and_then(|year| year.parse::<i32>().ok()),
        content_status: text(movie.status),
        original_language: movie.original_language.as_deref().and_then(iso639_2),
        runtime_minutes: movie.runtime.unwrap_or_default(),
        overview: text(movie.overview),
        popularity: movie.popularity.filter(|value| value.is_finite()),
        studio: movie
            .production_companies
            .unwrap_or_default()
            .into_iter()
            .next()
            .map(|company| text(company.name))
            .unwrap_or_default(),
        genres: movie
            .genres
            .unwrap_or_default()
            .into_iter()
            .map(|genre| text(genre.name))
            .filter(|name| !name.is_empty())
            .collect(),
        poster_url: tmdb_image_url(movie.poster_path.as_deref()).unwrap_or_default(),
        background_url: tmdb_image_url(movie.backdrop_path.as_deref()),
        movie_release_dates: Some(bucket_release_dates(&release_results, market)),
        content_ratings: movie_content_ratings(&release_results),
        tmdb_release_date: (!release_date.is_empty()).then_some(release_date),
        ratings: movie_ratings(vote_average, movie.vote_count),
        tmdb_vote_average: vote_average,
        tmdb_vote_count: movie.vote_count,
        credits: movie_credits(movie.credits),
        ..Default::default()
    }
}

impl DirectMetadataGateway {
    /// A TMDB GET with the read token as `Authorization: Bearer`, never in the URL.
    /// `path` starts with `/`.
    pub(super) async fn tmdb_get<T: serde::de::DeserializeOwned>(
        &self,
        label: &'static str,
        path: &str,
        query: &[(&str, String)],
    ) -> AppResult<Fetched<T>> {
        let url = format!("{}{path}", self.config.tmdb_base);
        Ok(self
            .tmdb
            .get_json(label, &url, query, Some(&self.config.tmdb_token))
            .await?)
    }

    /// Our own movie id pins; a foreign smg id is kept as `redirected_from`.
    /// Then the first present of tmdb > imdb > tvdb decides; the others are not consulted.
    pub(super) async fn resolve_movie_ref(&self, r: &MovieTitleRef) -> AppResult<Option<Target>> {
        let mut redirected_from = None;
        if let Some(smg_id) = r.smg_id.filter(|id| *id > 0) {
            match DirectId::decode(smg_id) {
                Some(id @ DirectId::TmdbMovie(_)) => {
                    return Ok(Some(Target {
                        id,
                        redirected_from: None,
                        pinned: true,
                    }));
                }
                _ => redirected_from = Some(smg_id),
            }
        }
        let target = |tmdb_id: i64| Target {
            id: DirectId::TmdbMovie(tmdb_id),
            redirected_from,
            pinned: false,
        };
        if let Some(tmdb_id) = r.tmdb_id.filter(|id| *id > 0) {
            return Ok(Some(target(tmdb_id)));
        }
        if let Some(imdb_id) = r.imdb_id.as_deref().and_then(imdb_path_id) {
            let found = self
                .tmdb_get::<TmdbFind>(
                    "find",
                    &format!("/find/{imdb_id}"),
                    &[("external_source", "imdb_id".to_string())],
                )
                .await?;
            return Ok(match found {
                Fetched::Found(find) => find
                    .movie_results
                    .first()
                    .map(|movie| movie.id)
                    .filter(|id| *id > 0)
                    .map(target),
                Fetched::NotFound => None,
            });
        }
        if let Some(tvdb_id) = r.tvdb_id.filter(|id| *id > 0) {
            return Ok(self
                .tvdb_movie_tmdb_id(tvdb_id)
                .await?
                .filter(|id| *id > 0)
                .map(target));
        }
        Ok(None)
    }

    /// Identity is not stamped here; the caller stamps it.
    pub(super) async fn fetch_tmdb_movie(
        &self,
        tmdb_id: i64,
        language: &str,
        market: &str,
    ) -> AppResult<Fetched<MovieMetadata>> {
        let fetched = self
            .tmdb_get::<TmdbMovie>(
                "movie",
                &format!("/movie/{tmdb_id}"),
                &[
                    ("language", tmdb_language(language).to_string()),
                    ("append_to_response", MOVIE_APPENDS.to_string()),
                ],
            )
            .await?;
        Ok(match fetched {
            Fetched::Found(movie) => Fetched::Found(movie_metadata(movie, market)),
            Fetched::NotFound => Fetched::NotFound,
        })
    }
}

#[cfg(test)]
#[path = "tmdb_tests.rs"]
mod tests;
