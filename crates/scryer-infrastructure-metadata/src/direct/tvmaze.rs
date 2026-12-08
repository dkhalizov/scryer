//! TVmaze extra series aliases (owner T9).

use scryer_application::AppResult;
use scryer_domain::TaggedAlias;

use super::DirectMetadataGateway;

impl DirectMetadataGateway {
    /// Until T9 lands: no extra aliases.
    pub(super) async fn tvmaze_aliases(
        &self,
        tvdb_id: Option<i64>,
        imdb_id: Option<&str>,
    ) -> AppResult<Vec<TaggedAlias>> {
        let _ = (tvdb_id, imdb_id);
        Ok(vec![])
    }
}
