//! fork (P74): direct-adapter title ids are above `i32::MAX`. They must cross
//! GraphQL and reach the metadata gateway intact, in both directions.

use std::sync::{Arc, Mutex};

use scryer_application::{
    BulkMetadataResult, MetadataGateway, MetadataSearchItem, MetadataSearchQuery, MovieMetadata,
    MovieTitleBulkResult, MovieTitleRef, MultiMetadataSearchResult, RichMetadataSearchItem,
};

use super::*;

/// Answers every movie ref with its own smg id and records what arrived.
#[derive(Default)]
struct RecordingGateway {
    smg_ids: Mutex<Vec<Option<i64>>>,
}

fn unused() -> AppError {
    AppError::Repository("not used by the id-width test".into())
}

#[async_trait]
impl MetadataGateway for RecordingGateway {
    async fn search_tvdb(
        &self,
        _query: &str,
        _type_hint: &str,
        _year: Option<i32>,
    ) -> AppResult<Vec<MetadataSearchItem>> {
        Err(unused())
    }

    async fn search_tvdb_batch(
        &self,
        _queries: &[MetadataSearchQuery],
        _language: &str,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        Err(unused())
    }

    async fn search_tvdb_rich(
        &self,
        _query: &str,
        _type_hint: &str,
        _limit: i32,
        _language: &str,
        _year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        Err(unused())
    }

    async fn search_tvdb_multi(
        &self,
        _query: &str,
        _limit: i32,
        _language: &str,
    ) -> AppResult<MultiMetadataSearchResult> {
        Err(unused())
    }

    async fn get_movie(&self, _tvdb_id: i64, _language: &str) -> AppResult<MovieMetadata> {
        Err(unused())
    }

    async fn get_metadata_bulk(
        &self,
        _movie_tvdb_ids: &[i64],
        _series_tvdb_ids: &[i64],
        _language: &str,
    ) -> AppResult<BulkMetadataResult> {
        Err(unused())
    }

    async fn get_movie_titles_for_release_market(
        &self,
        refs: &[MovieTitleRef],
        _language: &str,
        _release_market: &str,
    ) -> AppResult<MovieTitleBulkResult> {
        let mut result = MovieTitleBulkResult::default();
        for (index, reference) in refs.iter().enumerate() {
            self.smg_ids.lock().unwrap().push(reference.smg_id);
            result.by_ref_index.insert(
                index,
                MovieMetadata {
                    smg_id: reference.smg_id,
                    name: "Invented Picture".to_string(),
                    ..MovieMetadata::default()
                },
            );
        }
        Ok(result)
    }
}

#[tokio::test]
async fn fork_metadata_id_width_survives_graphql() {
    let gateway = Arc::new(RecordingGateway::default());
    let ctx = TestContext::new_with_metadata_gateway(gateway.clone()).await;

    for smg_id in [1099512537777_i64, 3298535813330] {
        let body = gql(
            &ctx,
            r#"query($input: MetadataMovieInput!) {
                metadataMovie(input: $input) { smgId name }
            }"#,
            json!({ "input": { "smgId": smg_id } }),
        )
        .await;
        assert_no_errors(&body);
        assert_eq!(body["data"]["metadataMovie"]["smgId"], json!(smg_id));
        assert_eq!(body["data"]["metadataMovie"]["name"], "Invented Picture");
        assert_eq!(gateway.smg_ids.lock().unwrap().last().copied(), Some(Some(smg_id)));
    }
}
