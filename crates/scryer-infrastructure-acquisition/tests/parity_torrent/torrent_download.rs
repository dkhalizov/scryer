//! Parity net, torrent area, stream torrent_download (Sonarr DownloadServiceFixture).
//!
//! Suite: `scryer-infrastructure-acquisition::parity_torrent::son_torrent_retry_after`
//! IDs: SON-TORRENT-0119, 0120 (op `download.download_report` whose
//! `client_throws.inner.status` is 429; the id set is asserted to be exactly
//! those two).
//!
//! What the reference tests: a grab whose download URL answers 429 with a
//! `Retry-After` (seconds `300`, or an RFC 1123 date 300 s ahead) fails the
//! grab with ReleaseDownloadException, records one failure for the indexer
//! and backs it off about 5 minutes.
//!
//! Scryer code under test: `IndexerArtifactTransport::resolve`
//! (scryer-infrastructure-acquisition indexers/artifact_transport.rs:409), the
//! resolver every grab's download URL goes through. A 429 goes through
//! `scryer_outbound_http`'s `send_with_rate_limit_and_dispatch_observer`
//! (lib.rs:2825), which parses `Retry-After` (`parse_retry_after_at`, :3181)
//! and records a destination cooldown on the shared indexer registry
//! (`RateLimitRegistry::indexers()`), and the resolver returns
//! `AppError::TemporaryUnavailable { retry_after }`.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | `inner.retry_after` `"300"` | wiremock 429 with `Retry-After: 300` |
//! | `inner.retry_after_date_offset_s` 300, RFC1123 | wiremock 429 with `Retry-After: <now + 300 s as an HTTP-date>`, computed when the case runs |
//! | `expect.error` `ReleaseDownloadException` | the resolve call returned `AppError::TemporaryUnavailable` (named `ReleaseDownloadException` when so, else the error's Debug text) |
//! | `expect.indexer_failures` 1 | 1 when the registry holds an active cooldown for the destination (loopback `127.0.0.1:<port>`), else 0 |
//! | `expect.indexer_backoff_min` | the error's `retry_after` in minutes, to two decimals; a `{between: [lo, hi]}` matcher is answered with itself when the value is inside |
//!
//! Weak points: the reference counts a failure on the indexer; Scryer's
//! cooldown is per destination host (host:port on loopback), so
//! `indexer_failures` checks only that the 429 was recorded at all. With
//! no indexer id the resolver uses the destination derived from the URL.
//!
//! Ignored input keys: `clients`, `remote_episode` (the grab pipeline above
//! the resolver: client choice, episode ids), `client_throws.type`.
//!
//! Unmapped (tests: []): the other DownloadServiceFixture cases (SON-TORRENT-0115..0118,
//! 0121..0124, 0126): mock call counts, see torrent_tracked.rs in
//! scryer-application.

use std::sync::Arc;

use chrono::{Duration as ChronoDuration, Utc};
use scryer_application::{AppError, NullProxyConfigRepository};
use scryer_infrastructure_acquisition::indexers::artifact_transport::IndexerArtifactTransport;
use scryer_outbound_http::{DestinationKey, RateLimitRegistry};
use scryer_parity::Suite;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `expect` scalar or `{between: [lo, hi]}` against a number.
fn judge(expect: &Value, actual: f64) -> Value {
    match expect.get("between").and_then(Value::as_array) {
        Some(range) => {
            let (lo, hi) = (range[0].as_f64().unwrap(), range[1].as_f64().unwrap());
            if (lo..=hi).contains(&actual) { expect.clone() } else { json!({"value": actual}) }
        }
        None => json!((actual * 100.0).round() / 100.0),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn son_torrent_retry_after() {
    let Some(mut suite) = Suite::open("scryer-infrastructure-acquisition::parity_torrent::son_torrent_retry_after") else { return };
    let all: Vec<Value> = scryer_parity::corpus("corpus/reference/sonarr/torrent/DownloadServiceFixture.json");
    let cases: Vec<&Value> = all
        .iter()
        .filter(|c| c["input"]["given"]["client_throws"]["inner"]["status"] == 429)
        .collect();
    let ids: Vec<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["SON-TORRENT-0119", "SON-TORRENT-0120"]);

    // Servers stay alive for the whole test: a dropped server's port could be
    // handed to the next case, whose destination key would then already be cooling.
    let mut servers = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let inner = &case["input"]["given"]["client_throws"]["inner"];
        let header = match (inner["retry_after"].as_str(), inner["retry_after_date_offset_s"].as_i64()) {
            (Some(seconds), None) => seconds.to_string(),
            (None, Some(offset)) => (Utc::now() + ChronoDuration::seconds(offset))
                .format("%a, %d %b %Y %H:%M:%S GMT")
                .to_string(),
            other => panic!("{id}: unmapped retry-after input {other:?}"),
        };
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/download1.ext"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", header.as_str()))
            .mount(&server)
            .await;
        let transport = IndexerArtifactTransport::new(
            Arc::new(crate::Indexers(Vec::new())),
            Arc::new(NullProxyConfigRepository),
        );
        let key = DestinationKey::from(format!("127.0.0.1:{}", server.address().port()));
        assert!(
            RateLimitRegistry::indexers().active_destination_cooldown(&key).is_none(),
            "{id}: destination already cooling before the request"
        );
        let resolved = transport
            .resolve(None, &format!("{}/download1.ext", server.uri()), None)
            .await;
        // Harness fault, not a parity result: the request must have reached the mock.
        assert_eq!(
            server.received_requests().await.expect("request recording").len(),
            1,
            "{id}: the mock did not see exactly one request (loopback refused?): {resolved:?}"
        );
        let cooling = RateLimitRegistry::indexers().active_destination_cooldown(&key).is_some();

        let expect = case["expect"].as_object().unwrap();
        let mut actual = serde_json::Map::new();
        for (k, v) in expect {
            let a = match k.as_str() {
                "error" => match &resolved {
                    Err(AppError::TemporaryUnavailable { .. }) => json!("ReleaseDownloadException"),
                    other => json!(format!("{other:?}")),
                },
                "indexer_failures" => json!(u32::from(cooling)),
                "indexer_backoff_min" => {
                    let retry_after = match &resolved {
                        Err(AppError::TemporaryUnavailable { retry_after, .. }) => *retry_after,
                        _ => None,
                    };
                    match retry_after {
                        Some(delay) => judge(v, delay.as_secs_f64() / 60.0),
                        None => Value::Null,
                    }
                }
                other => panic!("{id}: unmapped expect key {other}"),
            };
            actual.insert(k.clone(), a);
        }
        suite.check(id, case["expect"].clone(), Value::Object(actual));
        servers.push(server);
    }
    suite.finish();
}
