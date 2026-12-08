//! Wiremock servers standing in for TMDB, TVDB and TVmaze.
//!
//! Each server's root is its provider base, so mocks mount provider paths
//! without the version prefix: TMDB `/movie/910001`, TVDB `/login`,
//! TVmaze `/lookup/shows`.

use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{DirectConfig, DirectMetadataGateway, SeriesSource};

pub(crate) struct Mocks {
    pub tmdb: MockServer,
    pub tvdb: MockServer,
    pub tvmaze: MockServer,
}

impl Mocks {
    pub(crate) async fn start() -> Self {
        Self {
            tmdb: MockServer::start().await,
            tvdb: MockServer::start().await,
            tvmaze: MockServer::start().await,
        }
    }

    /// Token "test-tmdb-token"; TVDB key "test-tvdb-key" when source is Tvdb. Unmatched TVmaze requests 404 (no extra aliases).
    pub(crate) fn gateway(&self, source: SeriesSource) -> DirectMetadataGateway {
        DirectMetadataGateway::new(DirectConfig::with_endpoints(
            &self.tmdb.uri(),
            &self.tvdb.uri(),
            &self.tvmaze.uri(),
            "test-tmdb-token",
            (source == SeriesSource::Tvdb).then_some("test-tvdb-key"),
            source,
        ))
    }
}

/// POST /login -> {"status":"success","data":{"token":<token>}}
pub(crate) async fn mount_tvdb_login(server: &MockServer, token: &str) {
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "success",
            "data": { "token": token },
        })))
        .mount(server)
        .await;
}

/// Reads `src/direct/fixtures/<path>` under `CARGO_MANIFEST_DIR`.
pub(crate) fn fixture(path: &str) -> serde_json::Value {
    let file = format!("{}/src/direct/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&file).unwrap_or_else(|error| panic!("{file}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{file}: {error}"))
}
