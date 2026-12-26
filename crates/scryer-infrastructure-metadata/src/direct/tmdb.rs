//! TMDB movies (owner T2; T6 adds aliases, T3 adds movie search helpers).
//!
//! Response fields are optional or defaulted wherever TMDB may send `null`:
//! a decode error fails the whole batch (outage rule).

use scryer_application::{
    AppError, AppResult, ContentCertification, ContentRating, MovieMetadata, MovieTitleRef,
};
use scryer_domain::title_spelling::{title_lookup_form, untagged_name_language};
use scryer_domain::{
    ExternalId, TaggedAlias, TitleCredit, TitleExternalRating, TitleRatingSummary,
};

use super::http::Fetched;
use super::lang::{iso639_2, merge_tagged_aliases, put_original_title_first, tmdb_language};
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
    original_title: Option<String>,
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
    #[serde(default)]
    alternative_titles: Option<TmdbAltTitles>,
    #[serde(default)]
    translations: Option<TmdbTranslations>,
}

#[derive(serde::Deserialize)]
pub(super) struct TmdbNamed {
    #[serde(default)]
    pub name: Option<String>,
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
pub(super) struct TmdbCredits {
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
struct TmdbAltTitles {
    #[serde(default)]
    titles: Vec<TmdbAltTitle>,
}

/// One `alternative_titles` entry (movie `titles[]`; TV `results[]` has the same keys).
#[derive(serde::Deserialize)]
pub(super) struct TmdbAltTitle {
    #[serde(default)]
    pub iso_3166_1: String,
    #[serde(default)]
    pub title: String,
}

/// The `translations` append, movie or TV.
#[derive(serde::Deserialize)]
pub(super) struct TmdbTranslations {
    #[serde(default)]
    pub translations: Vec<TmdbRawTranslation>,
}

#[derive(serde::Deserialize)]
pub(super) struct TmdbRawTranslation {
    #[serde(default)]
    iso_639_1: String,
    #[serde(default)]
    iso_3166_1: String,
    #[serde(default)]
    data: Option<TmdbTranslationData>,
}

/// Movies carry `title`, TV shows `name`. The top-level `name` is the language's name, not the title.
#[derive(serde::Deserialize)]
struct TmdbTranslationData {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

pub(super) struct TmdbTranslation {
    pub iso_639_1: String,
    pub iso_3166_1: String,
    pub name: String,
}

impl From<TmdbRawTranslation> for TmdbTranslation {
    fn from(raw: TmdbRawTranslation) -> Self {
        let data = raw.data;
        let name = data
            .and_then(|data| data.title.or(data.name))
            .unwrap_or_default();
        Self {
            iso_639_1: raw.iso_639_1,
            iso_3166_1: raw.iso_3166_1,
            name,
        }
    }
}

fn alias_country(country: &str) -> Option<String> {
    let country = country.trim();
    (!country.is_empty()).then(|| country.to_ascii_uppercase())
}

/// Alternative titles tagged by script and country, then translated titles by their language; empty names skipped,
/// deduped by (lookup form, language).
pub(super) fn tmdb_tagged_aliases(
    alternative: &[TmdbAltTitle],
    translations: &[TmdbTranslation],
) -> Vec<TaggedAlias> {
    let alternative = alternative.iter().map(|alt| {
        let name = alt.title.trim();
        let language = untagged_name_language(name, Some(alt.iso_3166_1.trim()))
            .unwrap_or_default()
            .to_string();
        (name, language, alias_country(&alt.iso_3166_1))
    });
    let translated = translations.iter().map(|translation| {
        let language = iso639_2(&translation.iso_639_1).unwrap_or_default();
        (
            translation.name.trim(),
            language,
            alias_country(&translation.iso_3166_1),
        )
    });
    let mut out = Vec::new();
    for (name, language, country) in alternative.chain(translated) {
        if name.is_empty() {
            continue;
        }
        merge_tagged_aliases(
            &mut out,
            vec![TaggedAlias {
                name: name.to_string(),
                language,
                country,
            }],
        );
    }
    out
}

/// Every alternative, translated and original title other than the main title, once per lookup form.
pub(super) fn movie_aliases(
    title: &str,
    original_title: Option<&str>,
    alternative: &[TmdbAltTitle],
    translations: &[TmdbTranslation],
) -> Vec<String> {
    let mut seen = vec![title_lookup_form(title)];
    let mut out = Vec::new();
    let names = alternative
        .iter()
        .map(|alt| alt.title.as_str())
        .chain(
            translations
                .iter()
                .map(|translation| translation.name.as_str()),
        )
        .chain(original_title);
    for name in names.map(str::trim).filter(|name| !name.is_empty()) {
        let form = title_lookup_form(name);
        if !seen.contains(&form) {
            seen.push(form);
            out.push(name.to_string());
        }
    }
    out
}

/// TMDB sends `null` for some keys a hit usually has (`release_date`, `overview`).
pub(super) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}

/// One `/search/movie` result.
#[derive(serde::Deserialize)]
pub(super) struct TmdbMovieHit {
    pub id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub original_title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub release_date: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub popularity: f64,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub overview: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub original_language: String,
}

#[derive(serde::Deserialize)]
struct TmdbMovieSearch {
    #[serde(default)]
    results: Vec<TmdbMovieHit>,
}

/// The year of a `YYYY-MM-DD` date; `None` when blank or malformed.
pub(super) fn date_year(date: &str) -> Option<i32> {
    date.trim().get(..4).and_then(|year| year.parse().ok())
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

pub(super) fn text(value: Option<String>) -> String {
    value
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

/// An IMDb id safe to put in a URL path; anything else is no id.
pub(super) fn imdb_path_id(value: &str) -> Option<&str> {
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
pub(super) fn movie_credits(credits: Option<TmdbCredits>) -> Vec<TitleCredit> {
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
pub(super) fn movie_ratings(average: Option<f64>, count: Option<i64>) -> TitleRatingSummary {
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
    let name = text(movie.title);
    let alternative = movie
        .alternative_titles
        .map(|titles| titles.titles)
        .unwrap_or_default();
    let translations = movie
        .translations
        .map(|translations| translations.translations)
        .unwrap_or_default()
        .into_iter()
        .map(TmdbTranslation::from)
        .collect::<Vec<_>>();
    let aliases = movie_aliases(
        &name,
        movie.original_title.as_deref(),
        &alternative,
        &translations,
    );
    let original_language = movie.original_language.as_deref().and_then(iso639_2);
    let mut tagged_aliases = tmdb_tagged_aliases(&alternative, &translations);
    put_original_title_first(
        &mut tagged_aliases,
        &name,
        movie.original_title.as_deref(),
        original_language.as_deref(),
    );
    MovieMetadata {
        external_ids,
        primary_source: "tmdb".to_string(),
        tvdb_id: None,
        tmdb_id: Some(movie.id),
        imdb_id,
        name,
        year: release_date
            .get(..4)
            .and_then(|year| year.parse::<i32>().ok()),
        content_status: text(movie.status),
        original_language,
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
        aliases,
        tagged_aliases,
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

    /// `/search/movie`, page 1 only, adult titles excluded. A 404 is a failure: the endpoint is fixed.
    pub(super) async fn tmdb_search_movies(
        &self,
        query: &str,
        year: Option<i32>,
        language: &str,
    ) -> AppResult<Vec<TmdbMovieHit>> {
        let mut params = vec![("query", query.trim().to_string())];
        params.extend(year.map(|year| ("year", year.to_string())));
        params.push(("language", tmdb_language(language).to_string()));
        params.push(("include_adult", "false".to_string()));
        match self
            .tmdb_get::<TmdbMovieSearch>("search_movie", "/search/movie", &params)
            .await?
        {
            Fetched::Found(search) => Ok(search.results),
            Fetched::NotFound => Err(AppError::Repository(
                "direct metadata: tmdb search_movie: 404".into(),
            )),
        }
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
