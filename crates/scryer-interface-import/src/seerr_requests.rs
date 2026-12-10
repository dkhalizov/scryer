//! fork (P83): `importSeerrRequests`, Seerr's request history onto the titles
//! the import scan put in the library.

use async_graphql::{Context, Object, Result as GqlResult, SimpleObject};
use scryer_domain::AppPermission;
use scryer_interface_core::{app_from_ctx, require_config_app_permission, to_gql_error};
use scryer_interface_media::types::ExternalImportConnectionInput;

#[derive(Default)]
pub struct SeerrRequestImportMutations;

/// Counts from one Seerr request import.
#[derive(SimpleObject)]
pub struct ImportSeerrRequestsPayload {
    /// Titles that got their Seerr request.
    pub imported: i32,
    /// Titles skipped because they already had a request.
    pub skipped_existing: i32,
    /// Approved Seerr requests whose title is not in the library.
    pub unmatched_title: i32,
    /// Matched Seerr requests filed under the calling admin because no Scryer user matched the requester.
    pub requester_fallback: i32,
}

#[Object]
impl SeerrRequestImportMutations {
    /// Import Seerr's approved requests as approved requests on titles already in the library, keeping Seerr's dates and requesters. Run after the import scan. Re-running skips titles that have a request. The API key is used for this call only and never stored.
    async fn import_seerr_requests(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Seerr (or Overseerr/Jellyseerr) base URL and API key.")]
        input: ExternalImportConnectionInput,
    ) -> GqlResult<ImportSeerrRequestsPayload> {
        let actor = require_config_app_permission(ctx, AppPermission::ManageSystemSettings).await?;
        let report = app_from_ctx(ctx)?
            .import_seerr_requests(&actor, &input.base_url, &input.api_key)
            .await
            .map_err(to_gql_error)?;
        let count = |value: u64| i32::try_from(value).unwrap_or(i32::MAX);
        Ok(ImportSeerrRequestsPayload {
            imported: count(report.imported),
            skipped_existing: count(report.skipped_existing),
            unmatched_title: count(report.unmatched_title),
            requester_fallback: count(report.requester_fallback),
        })
    }
}
