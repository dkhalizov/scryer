//! TMDB TV shows: the TMDB series source and tag-3 titles (owner T5).
//!
//! Every field TMDB may send as `null` is optional or defaulted: a decode error
//! fails the whole batch (outage rule).

use scryer_application::{
    AppError, AppResult, ContentCertification, ContentRating, EpisodeMetadata, SeasonMetadata,
    SeriesMetadata,
};
use scryer_domain::ExternalId;
use serde::Deserialize;

use super::config::SeriesSource;
use super::http::Fetched;
use super::lang::{iso639_2, put_original_title_first, tmdb_language};
use super::tmdb::{
    TmdbAltTitle, TmdbCredits, TmdbNamed, TmdbTranslation, TmdbTranslations, date_year,
    imdb_path_id, movie_aliases, movie_credits, movie_ratings, null_as_default, text,
    tmdb_image_url, tmdb_tagged_aliases,
};
use super::tvdb::air_date;
use super::{DirectId, DirectMetadataGateway, Target};

const TV_APPENDS: &str = "alternative_titles,translations,external_ids,content_ratings,credits";

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbTv {
    id: i64,
    name: Option<String>,
    original_name: Option<String>,
    first_air_date: Option<String>,
    status: Option<String>,
    original_language: Option<String>,
    overview: Option<String>,
    networks: Option<Vec<TmdbNamed>>,
    episode_run_time: Option<Vec<i32>>,
    genres: Option<Vec<TmdbNamed>>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    vote_average: Option<f64>,
    vote_count: Option<i64>,
    seasons: Option<Vec<TmdbSeasonSummary>>,
    external_ids: Option<TmdbTvExternalIds>,
    content_ratings: Option<TmdbTvContentRatings>,
    credits: Option<TmdbCredits>,
    alternative_titles: Option<TmdbTvAltTitles>,
    translations: Option<TmdbTranslations>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbSeasonSummary {
    id: i64,
    season_number: Option<i32>,
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbSeason {
    episodes: Option<Vec<TmdbEpisode>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbEpisode {
    id: i64,
    name: Option<String>,
    overview: Option<String>,
    air_date: Option<String>,
    season_number: Option<i32>,
    episode_number: Option<i32>,
    runtime: Option<i32>,
    still_path: Option<String>,
}

/// The `external_ids` append and `GET /tv/{id}/external_ids`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbTvExternalIds {
    imdb_id: Option<String>,
    tvdb_id: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbTvContentRatings {
    results: Vec<TmdbTvContentRating>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbTvContentRating {
    iso_3166_1: Option<String>,
    rating: Option<String>,
}

/// TV `alternative_titles` uses `results[]` where movies use `titles[]`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbTvAltTitles {
    results: Vec<TmdbAltTitle>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbFindTv {
    tv_results: Vec<TmdbFindTvResult>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbFindTvResult {
    id: i64,
}

/// One `/search/tv` result.
#[derive(Deserialize)]
pub(super) struct TmdbTvHit {
    pub id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub original_name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub first_air_date: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub popularity: f64,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub overview: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub original_language: String,
}

#[derive(Deserialize)]
struct TmdbTvSearch {
    #[serde(default)]
    results: Vec<TmdbTvHit>,
}

/// TMDB's show status in the words TVDB and the app use.
pub(super) fn tmdb_tv_status(status: &str) -> String {
    let status = status.trim();
    match status {
        "Returning Series" => "Continuing",
        "Ended" => "Ended",
        "Canceled" => "Ended",
        "In Production" => "Upcoming",
        "Planned" => "Upcoming",
        other => other,
    }
    .to_string()
}

fn tv_content_ratings(results: Vec<TmdbTvContentRating>) -> Vec<ContentRating> {
    results
        .into_iter()
        .filter_map(|row| {
            let country = text(row.iso_3166_1);
            let value = text(row.rating);
            (!country.is_empty() && !value.is_empty()).then(|| ContentRating {
                country,
                certifications: vec![ContentCertification {
                    value,
                    source: "tmdb".to_string(),
                    release_type: None,
                }],
                age_rating: None,
                age_rating_source: None,
            })
        })
        .collect()
}

fn tv_episode(episode: TmdbEpisode, season_number: i32) -> Option<EpisodeMetadata> {
    Some(EpisodeMetadata {
        tvdb_id: 0,
        tmdb_id: Some(episode.id).filter(|id| *id > 0),
        episode_number: episode.episode_number?,
        name: text(episode.name),
        aired: air_date(episode.air_date),
        runtime_minutes: episode.runtime.unwrap_or_default(),
        is_filler: false,
        is_recap: false,
        overview: text(episode.overview),
        absolute_number: String::new(),
        contiguous_absolute_number: None,
        season_number: episode.season_number.unwrap_or(season_number),
        image_url: tmdb_image_url(episode.still_path.as_deref()).unwrap_or_default(),
    })
}

/// Identity is not stamped here; the caller stamps it.
fn tv_metadata(show: TmdbTv, episodes: Vec<EpisodeMetadata>) -> SeriesMetadata {
    let ids = show.external_ids.unwrap_or_default();
    let tvdb_id = ids.tvdb_id.filter(|id| *id > 0);
    let imdb_id = text(ids.imdb_id);
    let mut external_ids = vec![ExternalId::with_kind("tmdb", "series", show.id.to_string())];
    external_ids.extend(tvdb_id.map(|id| ExternalId::with_kind("tvdb", "series", id.to_string())));
    if imdb_path_id(&imdb_id).is_some() {
        external_ids.push(ExternalId::with_kind("imdb", "series", imdb_id));
    }
    let name = text(show.name);
    let alternative = show
        .alternative_titles
        .map(|titles| titles.results)
        .unwrap_or_default();
    let translations = show
        .translations
        .map(|translations| translations.translations)
        .unwrap_or_default()
        .into_iter()
        .map(TmdbTranslation::from)
        .collect::<Vec<_>>();
    let first_air_date = text(show.first_air_date);
    let vote_average = show.vote_average.filter(|value| value.is_finite());
    let seasons = show
        .seasons
        .unwrap_or_default()
        .into_iter()
        .filter_map(|season| {
            Some(SeasonMetadata {
                tvdb_id: 0,
                tmdb_id: Some(season.id).filter(|id| *id > 0),
                number: season.season_number?,
                label: text(season.name),
                episode_type: "official".to_string(),
            })
        })
        .collect();
    let original_language = show.original_language.as_deref().and_then(iso639_2);
    let mut tagged_aliases = tmdb_tagged_aliases(&alternative, &translations);
    put_original_title_first(
        &mut tagged_aliases,
        &name,
        show.original_name.as_deref(),
        original_language.as_deref(),
    );
    SeriesMetadata {
        external_ids,
        primary_source: "tmdb".to_string(),
        tvdb_id: tvdb_id.unwrap_or_default(),
        tmdb_id: Some(show.id),
        aliases: movie_aliases(
            &name,
            show.original_name.as_deref(),
            &alternative,
            &translations,
        ),
        tagged_aliases,
        sort_name: name.clone(),
        name,
        year: date_year(&first_air_date),
        content_status: tmdb_tv_status(show.status.as_deref().unwrap_or_default()),
        first_aired: air_date(Some(first_air_date)),
        overview: text(show.overview),
        network: show
            .networks
            .unwrap_or_default()
            .into_iter()
            .next()
            .map(|network| text(network.name))
            .unwrap_or_default(),
        runtime_minutes: show
            .episode_run_time
            .unwrap_or_default()
            .first()
            .copied()
            .unwrap_or_default(),
        poster_url: tmdb_image_url(show.poster_path.as_deref()).unwrap_or_default(),
        background_url: tmdb_image_url(show.backdrop_path.as_deref()),
        original_language,
        seasons,
        episodes,
        ratings: movie_ratings(vote_average, show.vote_count),
        credits: movie_credits(show.credits),
        genres: show
            .genres
            .unwrap_or_default()
            .into_iter()
            .map(|genre| text(genre.name))
            .filter(|name| !name.is_empty())
            .collect(),
        content_ratings: tv_content_ratings(
            show.content_ratings
                .map(|ratings| ratings.results)
                .unwrap_or_default(),
        ),
        ..Default::default()
    }
}

impl DirectMetadataGateway {
    /// One `GET /tv/{id}/season/{n}` per listed season (appends unconfirmed, design 3b).
    /// A season 404 is `Err`: the show exists, so its season is not "missing".
    pub(super) async fn fetch_tmdb_series(
        &self,
        tmdb_id: i64,
        language: &str,
        include_episodes: bool,
    ) -> AppResult<Fetched<SeriesMetadata>> {
        let language = tmdb_language(language).to_string();
        let Fetched::Found(show) = self
            .tmdb_get::<TmdbTv>(
                "tv",
                &format!("/tv/{tmdb_id}"),
                &[
                    ("language", language.clone()),
                    ("append_to_response", TV_APPENDS.to_string()),
                ],
            )
            .await?
        else {
            return Ok(Fetched::NotFound);
        };
        let mut episodes = Vec::new();
        if include_episodes {
            let numbers = show
                .seasons
                .iter()
                .flatten()
                .filter_map(|season| season.season_number)
                .collect::<Vec<_>>();
            for number in numbers {
                let season = match self
                    .tmdb_get::<TmdbSeason>(
                        "tv_season",
                        &format!("/tv/{tmdb_id}/season/{number}"),
                        &[("language", language.clone())],
                    )
                    .await?
                {
                    Fetched::Found(season) => season,
                    Fetched::NotFound => {
                        return Err(AppError::Repository(
                            "direct metadata: tmdb tv_season: 404".into(),
                        ));
                    }
                };
                episodes.extend(
                    season
                        .episodes
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|episode| tv_episode(episode, number)),
                );
            }
        }
        Ok(Fetched::Found(tv_metadata(show, episodes)))
    }

    /// `external_source` is `"tvdb_id"` or `"imdb_id"`; answers `tv_results[0].id`.
    pub(super) async fn tmdb_find_tv(
        &self,
        external_source: &str,
        id: &str,
    ) -> AppResult<Option<i64>> {
        let Some(id) = imdb_path_id(id) else {
            return Ok(None);
        };
        Ok(
            match self
                .tmdb_get::<TmdbFindTv>(
                    "find",
                    &format!("/find/{id}"),
                    &[("external_source", external_source.to_string())],
                )
                .await?
            {
                Fetched::Found(find) => find
                    .tv_results
                    .first()
                    .map(|show| show.id)
                    .filter(|id| *id > 0),
                Fetched::NotFound => None,
            },
        )
    }

    async fn tmdb_tv_external_ids(&self, tmdb_id: i64) -> AppResult<Fetched<TmdbTvExternalIds>> {
        self.tmdb_get(
            "tv_external_ids",
            &format!("/tv/{tmdb_id}/external_ids"),
            &[],
        )
        .await
    }

    /// `external_ids.tvdb_id` -> tag 2; none: the Tvdb source asks TVDB by the
    /// TMDB id (confirmed against the hit's remote ids), else tag 3. A 404 is `None`.
    pub(super) async fn series_target_from_tmdb(&self, tmdb_id: i64) -> AppResult<Option<Target>> {
        let Fetched::Found(ids) = self.tmdb_tv_external_ids(tmdb_id).await? else {
            return Ok(None);
        };
        let tvdb_id = match ids.tvdb_id.filter(|id| *id > 0) {
            Some(tvdb_id) => Some(tvdb_id),
            None if self.config.series_source == SeriesSource::Tvdb => {
                self.tvdb_series_id_by_tmdb(tmdb_id).await?
            }
            None => None,
        };
        Ok(Some(Target {
            id: tvdb_id.map_or(DirectId::TmdbSeries(tmdb_id), DirectId::TvdbSeries),
            redirected_from: None,
            pinned: false,
        }))
    }

    pub(super) async fn series_target_from_imdb_via_tmdb(
        &self,
        imdb_id: &str,
    ) -> AppResult<Option<Target>> {
        match self.tmdb_find_tv("imdb_id", imdb_id).await? {
            Some(tmdb_id) => self.series_target_from_tmdb(tmdb_id).await,
            None => Ok(None),
        }
    }

    /// A tag-3 title that gained a TVDB id becomes tag 2 with a redirect;
    /// otherwise the tag-3 id stays pinned (a 404 there is the fetch's to report).
    pub(super) async fn resolve_tag3(&self, tmdb_id: i64) -> AppResult<Target> {
        let tag3 = DirectId::TmdbSeries(tmdb_id);
        let gained = match self.tmdb_tv_external_ids(tmdb_id).await? {
            Fetched::Found(ids) => ids.tvdb_id.filter(|id| *id > 0),
            Fetched::NotFound => None,
        };
        Ok(match gained {
            Some(tvdb_id) => {
                tracing::warn!(
                    tmdb_id,
                    tvdb_id,
                    "tmdb-only series gained a tvdb id; moving to the tvdb identity"
                );
                Target {
                    id: DirectId::TvdbSeries(tvdb_id),
                    redirected_from: Some(tag3.encode()),
                    pinned: false,
                }
            }
            None => Target {
                id: tag3,
                redirected_from: None,
                pinned: true,
            },
        })
    }

    /// `/search/tv`, page 1 only, adult titles excluded. A 404 is a failure: the endpoint is fixed.
    pub(super) async fn tmdb_search_tv(
        &self,
        query: &str,
        year: Option<i32>,
        language: &str,
    ) -> AppResult<Vec<TmdbTvHit>> {
        let mut params = vec![("query", query.trim().to_string())];
        params.extend(year.map(|year| ("first_air_date_year", year.to_string())));
        params.push(("language", tmdb_language(language).to_string()));
        params.push(("include_adult", "false".to_string()));
        match self
            .tmdb_get::<TmdbTvSearch>("search_tv", "/search/tv", &params)
            .await?
        {
            Fetched::Found(search) => Ok(search.results),
            Fetched::NotFound => Err(AppError::Repository(
                "direct metadata: tmdb search_tv: 404".into(),
            )),
        }
    }
}

#[cfg(test)]
#[path = "tmdb_tv_tests.rs"]
mod tests;
