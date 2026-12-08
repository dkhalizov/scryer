//! Title search (owner T3 for movies, T5 for series).

use std::collections::HashMap;

use scryer_application::{
    AppResult, MetadataSearchItem, MetadataSearchQuery, RichMetadataSearchItem,
};
use scryer_domain::ExternalId;

use super::config::SeriesSource;
use super::http::Fetched;
use super::ids::{primary_source, stamp_identity};
use super::lang::iso639_2;
use super::matching::{
    Candidate, MatchKind, auto_match_contenders, external_id_match, rank_for_auto_match,
};
use super::tmdb::{TmdbMovieHit, date_year, tmdb_image_url};
use super::tmdb_tv::TmdbTvHit;
use super::{DirectId, DirectMetadataGateway, Target, movie_ref_from_query, series_ref_from_query};

/// TMDB TV hits that get an identity lookup; the auto-match rule reads no further.
const TMDB_SERIES_TOP: usize = 10;

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn movie_candidate(hit: TmdbMovieHit) -> Candidate {
    Candidate {
        id: DirectId::TmdbMovie(hit.id),
        year: date_year(&hit.release_date),
        other_names: vec![hit.original_title],
        name: hit.title,
        popularity: hit.popularity,
        primary_source: "tmdb",
        tvdb_id: None,
        external_ids: vec![ExternalId::with_kind("tmdb", "movie", hit.id.to_string())],
    }
}

fn movie_rich_item(hit: TmdbMovieHit) -> RichMetadataSearchItem {
    let id = DirectId::TmdbMovie(hit.id);
    let mut smg_id = None;
    let mut external_ids = vec![ExternalId::with_kind("tmdb", "movie", hit.id.to_string())];
    stamp_identity(id, &mut smg_id, &mut external_ids);
    RichMetadataSearchItem {
        tvdb_id: String::new(),
        smg_id,
        primary_source: Some("tmdb".to_string()),
        external_ids,
        name: hit.title.trim().to_string(),
        imdb_id: None,
        slug: None,
        type_hint: Some("movie".to_string()),
        year: date_year(&hit.release_date),
        status: None,
        overview: non_empty(&hit.overview),
        popularity: hit.popularity.is_finite().then_some(hit.popularity),
        poster_url: tmdb_image_url(hit.poster_path.as_deref()),
        language: iso639_2(&hit.original_language),
        runtime_minutes: None,
        sort_title: None,
    }
}

/// The TVDB id of a tag-2 series; `None` otherwise.
fn tag2_tvdb_id(id: DirectId) -> Option<i64> {
    match id {
        DirectId::TvdbSeries(tvdb_id) => Some(tvdb_id),
        _ => None,
    }
}

/// The provider ids a series hit is known by: its TVDB id for tag 2, its TMDB id when known.
fn series_external_ids(id: DirectId, tmdb_id: Option<i64>) -> Vec<ExternalId> {
    let mut external_ids = Vec::new();
    external_ids.extend(
        tag2_tvdb_id(id)
            .map(|tvdb_id| ExternalId::with_kind("tvdb", "series", tvdb_id.to_string())),
    );
    let tmdb_id = tmdb_id.or(match id {
        DirectId::TmdbSeries(tmdb_id) => Some(tmdb_id),
        _ => None,
    });
    external_ids.extend(
        tmdb_id.map(|tmdb_id| ExternalId::with_kind("tmdb", "series", tmdb_id.to_string())),
    );
    external_ids
}

/// The identity part of a series rich item; the caller fills the display fields.
fn series_rich_item(
    id: DirectId,
    source: SeriesSource,
    tmdb_id: Option<i64>,
    name: String,
    year: Option<i32>,
) -> RichMetadataSearchItem {
    let mut smg_id = None;
    let mut external_ids = series_external_ids(id, tmdb_id);
    stamp_identity(id, &mut smg_id, &mut external_ids);
    RichMetadataSearchItem {
        tvdb_id: tag2_tvdb_id(id)
            .map(|tvdb_id| tvdb_id.to_string())
            .unwrap_or_default(),
        smg_id,
        primary_source: Some(primary_source(id, source).to_string()),
        external_ids,
        name: name.trim().to_string(),
        imdb_id: None,
        slug: None,
        type_hint: Some("series".to_string()),
        year,
        status: None,
        overview: None,
        popularity: None,
        poster_url: None,
        language: None,
        runtime_minutes: None,
        sort_title: None,
    }
}

impl DirectMetadataGateway {
    /// Hits in TMDB's order, at most `limit` (the caller clamps it).
    pub(super) async fn search_movies_rich(
        &self,
        query: &str,
        limit: usize,
        language: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        let mut hits = self.tmdb_search_movies(query, year, language).await?;
        // fork (P77): TMDB's `year` matches any release date; hits from that year lead (stable).
        if let Some(year) = year {
            hits.sort_by_key(|hit| date_year(&hit.release_date) != Some(year));
        }
        Ok(hits.into_iter().take(limit).map(movie_rich_item).collect())
    }

    /// An id-carrying query answers the one title its id names; an unknown id falls back to the text rule.
    pub(super) async fn search_movies_batch(
        &self,
        queries: &[MetadataSearchQuery],
        language: &str,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        let mut answer = HashMap::new();
        for query in queries {
            if answer.contains_key(query) {
                continue;
            }
            let items = match self.search_movie_by_id(query, language).await? {
                Some(item) => vec![item],
                None if query.query.trim().is_empty() => vec![],
                None => {
                    let candidates = self
                        .tmdb_search_movies(&query.query, query.year, language)
                        .await?
                        .into_iter()
                        .map(movie_candidate)
                        .collect();
                    rank_for_auto_match(&query.query, query.year, MatchKind::Movie, candidates)
                }
            };
            answer.insert(query.clone(), items);
        }
        Ok(answer)
    }

    /// `None` when the query carries no id, or its id resolves to nothing TMDB has.
    async fn search_movie_by_id(
        &self,
        query: &MetadataSearchQuery,
        language: &str,
    ) -> AppResult<Option<MetadataSearchItem>> {
        let Some(reference) = movie_ref_from_query(query) else {
            return Ok(None);
        };
        // The order `resolve_movie_ref` consults the ids in.
        let source = if reference.tmdb_id.is_some() {
            "tmdb"
        } else if reference.imdb_id.is_some() {
            "imdb"
        } else {
            "tvdb"
        };
        let Some(target) = self.resolve_movie_ref(&reference).await? else {
            return Ok(None);
        };
        let Fetched::Found(movie) = self
            .fetch_tmdb_movie(target.id.provider_id(), language, "US")
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(external_id_match(
            target.id,
            movie.name,
            movie.year,
            source,
            "tmdb",
            None,
            movie.external_ids,
        )))
    }

    pub(super) async fn search_series_rich(
        &self,
        query: &str,
        limit: usize,
        language: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        let source = self.config.series_source;
        Ok(match source {
            SeriesSource::Tvdb => self
                .tvdb_search_series(query, year, language)
                .await?
                .into_iter()
                .take(limit)
                .map(|hit| {
                    let id = DirectId::TvdbSeries(hit.tvdb_id);
                    let item = series_rich_item(id, source, None, hit.name, hit.year);
                    RichMetadataSearchItem {
                        status: non_empty(&hit.status),
                        overview: non_empty(&hit.overview),
                        poster_url: hit.image_url,
                        language: non_empty(&hit.primary_language),
                        ..item
                    }
                })
                .collect(),
            SeriesSource::Tmdb => self
                .tmdb_series_hits(query, year, language, limit)
                .await?
                .into_iter()
                .map(|(hit, target)| {
                    let item = series_rich_item(
                        target.id,
                        source,
                        Some(hit.id),
                        hit.name,
                        date_year(&hit.first_air_date),
                    );
                    RichMetadataSearchItem {
                        overview: non_empty(&hit.overview),
                        popularity: hit.popularity.is_finite().then_some(hit.popularity),
                        poster_url: tmdb_image_url(hit.poster_path.as_deref()),
                        language: iso639_2(&hit.original_language),
                        ..item
                    }
                })
                .collect(),
        })
    }

    /// Mirrors `search_movies_batch`: an id-carrying query answers the one title
    /// its id names; an unknown id falls back to the text rule.
    pub(super) async fn search_series_batch(
        &self,
        queries: &[MetadataSearchQuery],
        language: &str,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        let mut answer = HashMap::new();
        for query in queries {
            if answer.contains_key(query) {
                continue;
            }
            let items = match self.search_series_by_id(query, language).await? {
                Some(item) => vec![item],
                None if query.query.trim().is_empty() => vec![],
                None => {
                    let candidates = self
                        .series_candidates(&query.query, query.year, language)
                        .await?;
                    rank_for_auto_match(&query.query, query.year, MatchKind::Series, candidates)
                }
            };
            answer.insert(query.clone(), items);
        }
        Ok(answer)
    }

    /// `None` when the query carries no id, or its id resolves to nothing the provider has.
    async fn search_series_by_id(
        &self,
        query: &MetadataSearchQuery,
        language: &str,
    ) -> AppResult<Option<MetadataSearchItem>> {
        let Some(reference) = series_ref_from_query(query) else {
            return Ok(None);
        };
        // The order `resolve_series_ref` consults the ids in.
        let source = if reference.tvdb_id.is_some() {
            "tvdb"
        } else if reference.tmdb_id.is_some() {
            "tmdb"
        } else {
            "imdb"
        };
        let Some(target) = self.resolve_series_ref(&reference).await? else {
            return Ok(None);
        };
        let Fetched::Found(series) = self
            .fetch_series_base(target.id, language, false, false)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(external_id_match(
            target.id,
            series.name,
            series.year,
            source,
            primary_source(target.id, self.config.series_source),
            tag2_tvdb_id(target.id),
            series.external_ids,
        )))
    }

    async fn series_candidates(
        &self,
        query: &str,
        year: Option<i32>,
        language: &str,
    ) -> AppResult<Vec<Candidate>> {
        let source = self.config.series_source;
        Ok(match source {
            // TVDB search has no popularity: 0.0 keeps its order through the stable sort.
            SeriesSource::Tvdb => {
                let mut candidates = self
                    .tvdb_search_series(query, year, language)
                    .await?
                    .into_iter()
                    .map(|hit| {
                        let id = DirectId::TvdbSeries(hit.tvdb_id);
                        Candidate {
                            id,
                            name: hit.name,
                            other_names: hit.aliases.into_iter().chain(hit.translations).collect(),
                            year: hit.year,
                            popularity: 0.0,
                            primary_source: primary_source(id, source),
                            tvdb_id: tag2_tvdb_id(id),
                            external_ids: series_external_ids(id, None),
                        }
                    })
                    .collect::<Vec<_>>();
                // fork (P77): when several hits tie for the auto-match, each one's TVDB score decides.
                let contenders = auto_match_contenders(query, year, MatchKind::Series, &candidates);
                if contenders.len() > 1 {
                    for index in contenders {
                        if let Some(tvdb_id) = candidates[index].tvdb_id {
                            candidates[index].popularity = self.tvdb_series_score(tvdb_id).await?;
                        }
                    }
                }
                candidates
            }
            SeriesSource::Tmdb => self
                .tmdb_series_hits(query, year, language, TMDB_SERIES_TOP)
                .await?
                .into_iter()
                .map(|(hit, target)| Candidate {
                    id: target.id,
                    year: date_year(&hit.first_air_date),
                    other_names: vec![hit.original_name],
                    name: hit.name,
                    popularity: hit.popularity,
                    primary_source: primary_source(target.id, source),
                    tvdb_id: tag2_tvdb_id(target.id),
                    external_ids: series_external_ids(target.id, Some(hit.id)),
                })
                .collect(),
        })
    }

    /// The first `cap` TMDB TV hits (at most 10) with their identity; a hit
    /// whose ids 404 is dropped.
    /// ponytail: one external_ids call per hit; batch through `append_to_response` if search gets slow.
    async fn tmdb_series_hits(
        &self,
        query: &str,
        year: Option<i32>,
        language: &str,
        cap: usize,
    ) -> AppResult<Vec<(TmdbTvHit, Target)>> {
        let mut out = Vec::new();
        let hits = self.tmdb_search_tv(query, year, language).await?;
        for hit in hits.into_iter().take(cap.min(TMDB_SERIES_TOP)) {
            if let Some(target) = self.series_target_from_tmdb(hit.id).await? {
                out.push((hit, target));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "search_series_tests.rs"]
mod series_tests;
