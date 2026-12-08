//! Title search (owner T3 for movies, T5 for series).

use std::collections::HashMap;

use scryer_application::{
    AppError, AppResult, MetadataSearchItem, MetadataSearchQuery, RichMetadataSearchItem,
};

use super::DirectMetadataGateway;

impl DirectMetadataGateway {
    pub(super) async fn search_movies_rich(
        &self,
        query: &str,
        limit: usize,
        language: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        let _ = (query, limit, language, year);
        Err(AppError::Repository(
            "direct metadata: search_movies_rich lands in T3".into(),
        ))
    }

    pub(super) async fn search_movies_batch(
        &self,
        queries: &[MetadataSearchQuery],
        language: &str,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        let _ = (queries, language);
        Err(AppError::Repository(
            "direct metadata: search_movies_batch lands in T3".into(),
        ))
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
