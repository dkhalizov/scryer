//! TheTVDB v4 series and episodes (owner T4; T5 adds series search).

use scryer_application::{AppError, AppResult, SeriesMetadata};

use super::DirectMetadataGateway;
use super::http::Fetched;

/// TVDB login token and cached artwork types (fields land in T4).
#[derive(Default)]
pub(super) struct TvdbSession;

impl DirectMetadataGateway {
    pub(super) async fn fetch_tvdb_series(
        &self,
        tvdb_id: i64,
        language: &str,
        include_episodes: bool,
        include_episode_orders: bool,
    ) -> AppResult<Fetched<SeriesMetadata>> {
        let _ = (tvdb_id, language, include_episodes, include_episode_orders);
        Err(AppError::Repository(
            "direct metadata: fetch_tvdb_series lands in T4".into(),
        ))
    }

    /// `/search/remoteid/{id}` -> `series.id`.
    pub(super) async fn tvdb_series_id_by_remote(&self, remote_id: &str) -> AppResult<Option<i64>> {
        let _ = remote_id;
        Err(AppError::Repository(
            "direct metadata: tvdb_series_id_by_remote lands in T4".into(),
        ))
    }

    /// `/movies/{id}/extended` remote ids; `Ok(None)` without a TVDB key.
    pub(super) async fn tvdb_movie_tmdb_id(&self, tvdb_movie_id: i64) -> AppResult<Option<i64>> {
        let _ = tvdb_movie_id;
        Err(AppError::Repository(
            "direct metadata: tvdb_movie_tmdb_id lands in T4".into(),
        ))
    }
}
