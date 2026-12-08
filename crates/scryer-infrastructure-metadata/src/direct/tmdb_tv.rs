//! TMDB TV shows: the TMDB series source and tag-3 titles (owner T5).

use scryer_application::{AppError, AppResult, SeriesMetadata};

use super::http::Fetched;
use super::{DirectMetadataGateway, Target};

impl DirectMetadataGateway {
    pub(super) async fn fetch_tmdb_series(
        &self,
        tmdb_id: i64,
        language: &str,
        include_episodes: bool,
    ) -> AppResult<Fetched<SeriesMetadata>> {
        let _ = (tmdb_id, language, include_episodes);
        Err(AppError::Repository(
            "direct metadata: fetch_tmdb_series lands in T5".into(),
        ))
    }

    /// `external_source` is `"tvdb_id"` or `"imdb_id"`; answers `tv_results[0].id`.
    pub(super) async fn tmdb_find_tv(
        &self,
        external_source: &str,
        id: &str,
    ) -> AppResult<Option<i64>> {
        let _ = (external_source, id);
        Err(AppError::Repository(
            "direct metadata: tmdb_find_tv lands in T5".into(),
        ))
    }

    /// `external_ids.tvdb_id` -> tag 2, else tag 3.
    pub(super) async fn series_target_from_tmdb(&self, tmdb_id: i64) -> AppResult<Option<Target>> {
        let _ = tmdb_id;
        Err(AppError::Repository(
            "direct metadata: series_target_from_tmdb lands in T5".into(),
        ))
    }

    pub(super) async fn series_target_from_imdb_via_tmdb(
        &self,
        imdb_id: &str,
    ) -> AppResult<Option<Target>> {
        let _ = imdb_id;
        Err(AppError::Repository(
            "direct metadata: series_target_from_imdb_via_tmdb lands in T5".into(),
        ))
    }

    /// A tag-3 title that gained a TVDB id becomes tag 2 with a redirect.
    pub(super) async fn resolve_tag3(&self, tmdb_id: i64) -> AppResult<Target> {
        let _ = tmdb_id;
        Err(AppError::Repository(
            "direct metadata: resolve_tag3 lands in T5".into(),
        ))
    }
}
