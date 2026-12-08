//! Title search (owner T3 for movies, T5 for series).

use std::collections::HashMap;

use scryer_application::{
    AppError, AppResult, MetadataSearchItem, MetadataSearchQuery, RichMetadataSearchItem,
};
use scryer_domain::ExternalId;

use super::http::Fetched;
use super::ids::stamp_identity;
use super::lang::iso639_2;
use super::matching::{Candidate, MatchKind, external_id_match, rank_for_auto_match};
use super::tmdb::{TmdbMovieHit, date_year, tmdb_image_url};
use super::{DirectId, DirectMetadataGateway, movie_ref_from_query};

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

impl DirectMetadataGateway {
    /// Hits in TMDB's order, at most `limit` (the caller clamps it).
    pub(super) async fn search_movies_rich(
        &self,
        query: &str,
        limit: usize,
        language: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        Ok(self
            .tmdb_search_movies(query, year, language)
            .await?
            .into_iter()
            .take(limit)
            .map(movie_rich_item)
            .collect())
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
        let _ = (query, limit, language, year);
        Err(AppError::Repository(
            "direct metadata: search_series_rich lands in T5".into(),
        ))
    }

    pub(super) async fn search_series_batch(
        &self,
        queries: &[MetadataSearchQuery],
        language: &str,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        let _ = (queries, language);
        Err(AppError::Repository(
            "direct metadata: search_series_batch lands in T5".into(),
        ))
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
