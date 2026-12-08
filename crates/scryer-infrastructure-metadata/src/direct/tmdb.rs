//! TMDB movies (owner T2; T6 adds aliases, T3 adds movie search helpers).

use scryer_application::{AppError, AppResult, MovieMetadata, MovieTitleRef};

use super::http::Fetched;
use super::{DirectMetadataGateway, Target};

impl DirectMetadataGateway {
    pub(super) async fn resolve_movie_ref(&self, r: &MovieTitleRef) -> AppResult<Option<Target>> {
        let _ = r;
        Err(AppError::Repository(
            "direct metadata: resolve_movie_ref lands in T2".into(),
        ))
    }

    /// Identity is not stamped here; the caller stamps it.
    pub(super) async fn fetch_tmdb_movie(
        &self,
        tmdb_id: i64,
        language: &str,
        market: &str,
    ) -> AppResult<Fetched<MovieMetadata>> {
        let _ = (tmdb_id, language, market);
        Err(AppError::Repository(
            "direct metadata: fetch_tmdb_movie lands in T2".into(),
        ))
    }
}
