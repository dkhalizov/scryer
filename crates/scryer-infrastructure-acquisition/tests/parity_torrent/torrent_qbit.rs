//! Parity net, torrent area, stream torrent_qbit (Sonarr QBittorrentFixture).
//!
//! Suites:
//! - `scryer-infrastructure-acquisition::parity_torrent::son_torrent_redirect`:
//!   SON-TORRENT-0031, 0032 (a download URL redirected to a magnet or to
//!   another .torrent), see the second half of this header.
//! - `...::son_torrent_magnet_hash`, below.
//!
//! Suite `son_torrent_magnet_hash`:
//! IDs: SON-TORRENT-0024 (op `qbittorrent.download`, a magnet
//! `release.download_url` and a string `expect.download_id`; selected by
//! that, then `wants()`. 0025/0026 are magnets too but expect an error or a
//! call count and stay unmapped).
//!
//! What the reference tests: the download id of a magnet grab is the hash the
//! host computes from the link, `MagnetLink.Parse(url).InfoHash.ToHex()`
//! (Sonarr TorrentClientBase.cs:224, generic, not qBittorrent code);
//! qBittorrent's AddFromMagnetLink (QBittorrent.cs:71) only echoes that hash
//! back. A base32 btih comes out as 40-char hex.
//!
//! Scryer code under test: `accepted_download_submission_identity`
//! (scryer-application download_identity.rs:839, pub), called the way
//! acquisition/submission.rs:103 calls it after a grab. Its expected hash for
//! a magnet comes from `extract_magnet_info_hash` (types.rs:2559), and it is
//! the download id when the client reply carries no hash of its own.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | `release.download_url` (magnet) | `source_kind: MagnetUri`, `source_hint: <url>` |
//! | qBittorrent add echoes the host's hash (no hash of the client's own) | `accepted_info_hash: None`, `client_item_id: None` (the plugin is out of tree; the host's own value is what is compared) |
//! | no indexer-published hash | `info_hash_hint: None` |
//! | `QBittorrent.Download` returned id | `DownloadSubmissionIdentity.download_id` |
//! | upper-case hex id | Scryer's lower-case info hash (contracts.rs:288); compared case-insensitively |
//!
//! `initial_download_id` is None: Scryer's identity prefers the magnet hash
//! over it for a torrent client (download_identity.rs:864), so a wire id
//! would only matter when the magnet yields no hash at all.
//!
//! Echo note: `extract_magnet_info_hash` copies a 40-hex btih (lower-cased)
//! and decodes a 32-char base32 btih to hex (fork P21). For a hex magnet the
//! reference does the same (hex in, hex out), so a green there is a real match,
//! not an echo of the test. The only case today is base32, so it exercises the
//! decode.
//! `torrent_file_hash` equals the expected value but is never read here.
//!
//! Ignored input keys: `settings` (host, port, category: transport),
//! `preferences.dht_enabled` (the link has a tracker, so DHT does not gate
//! the add), `http_get` and `torrent_file_hash` (the fixture's shared mocks
//! for torrent-file grabs; a magnet grab never reads them), `release.title`,
//! `release.protocol` (always Torrent).
//!
//! Suite `son_torrent_redirect` (ops `qbittorrent.download` whose
//! `http_get.status` is a 3xx; the id set is asserted to be exactly 0031, 0032).
//!
//! What the reference tests: a release URL that answers 303/302 is followed
//! to a magnet or to another .torrent and the grab still gets a download id
//! (`expect.download_id` not empty). The redirect handling is the host's, not
//! qBittorrent's.
//!
//! Scryer code under test: `IndexerArtifactTransport::resolve`
//! (scryer-infrastructure-acquisition indexers/artifact_transport.rs:409), the
//! resolver every grab's download URL goes through (fetch loop :729, redirect
//! hops, magnet short-circuit), then `accepted_download_submission_identity`
//! for the download id, as in the magnet suite.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | `release.download_url` answering `http_get.status` + `location` | a wiremock route on loopback answering that status and Location |
//! | `location` a magnet | Location copied unchanged |
//! | `location` another .torrent URL (`test.sonarr.tv`, mocked 200 empty body, hash reader mocked) | `/final.torrent` on the same wiremock server, serving a minimal valid torrent (Scryer reads the hash from the bytes itself; an empty body is not a torrent) |
//! | `expect.download_id` `{not_empty}` | resolved artifact is a magnet or torrent file whose identity (`accepted_download_submission_identity`) is non-empty |
//!
//! Ignored input keys: `settings`, `preferences`, `release.title`,
//! `release.protocol`, `torrent_file_hash` (a mock of the plugin-side hash
//! reader).
//!
//! Unmapped (tests: []), with reasons: every other QBittorrentFixture case
//! (SON-TORRENT-0001..0023, 0025..0075); see the root header of
//! parity_torrent.rs.

use scryer_application::{
    AcceptedDownloadIdentityInput, DownloadSourceKind, accepted_download_submission_identity,
};
use scryer_application::{NullProxyConfigRepository, ResolvedDownloadArtifact};
use scryer_infrastructure_acquisition::indexers::artifact_transport::IndexerArtifactTransport;
use scryer_parity::Suite;
use serde_json::{Value, json};
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn son_torrent_magnet_hash() {
    let Some(mut suite) = Suite::open("scryer-infrastructure-acquisition::parity_torrent::son_torrent_magnet_hash") else { return };
    let cases: Vec<Value> = scryer_parity::corpus("corpus/reference/sonarr/torrent/QBittorrentFixture.json");
    for case in &cases {
        let id = case["id"].as_str().expect("case id");
        let url = case["input"]["given"]["release"]["download_url"].as_str().unwrap_or("");
        let Some(expected) = case["expect"]["download_id"].as_str() else { continue };
        if case["input"]["op"] != "qbittorrent.download" || !url.starts_with("magnet:") || !suite.wants(id) {
            continue;
        }
        let expected = expected.to_ascii_lowercase();
        let actual = accepted_download_submission_identity(AcceptedDownloadIdentityInput {
            initial_download_id: None,
            source_kind: Some(DownloadSourceKind::MagnetUri),
            source_hint: Some(url),
            info_hash_hint: None,
            client_type: Some("qbittorrent"),
            client_item_id: None,
            accepted_info_hash: None,
        })
        .download_id
        .map(|s| s.to_ascii_lowercase());
        suite.check(id, Some(expected), actual);
    }
    suite.finish();
}

/// info dict `{length: 1, name: "a", piece length: 16384, pieces: <20 bytes>}`.
const MINIMAL_TORRENT: &[u8] =
    b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAee";

#[tokio::test(flavor = "current_thread")]
async fn son_torrent_redirect() {
    let Some(mut suite) = Suite::open("scryer-infrastructure-acquisition::parity_torrent::son_torrent_redirect") else { return };
    let all: Vec<Value> = scryer_parity::corpus("corpus/reference/sonarr/torrent/QBittorrentFixture.json");
    let cases: Vec<&Value> = all
        .iter()
        .filter(|c| {
            c["input"]["op"] == "qbittorrent.download"
                && c["input"]["given"]["http_get"]["status"]
                    .as_u64()
                    .is_some_and(|s| (300..400).contains(&s))
        })
        .collect();
    let ids: Vec<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["SON-TORRENT-0031", "SON-TORRENT-0032"]);

    let mut servers = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let expect = case["expect"].as_object().unwrap();
        assert_eq!(expect.keys().collect::<Vec<_>>(), ["download_id"], "{id}: expect keys");
        let given = &case["input"]["given"]["http_get"];
        let server = MockServer::start().await;
        let location = given["location"].as_str().unwrap();
        let location = if location.starts_with("magnet:") {
            location.to_string()
        } else {
            Mock::given(method("GET"))
                .and(path("/final.torrent"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(MINIMAL_TORRENT))
                .mount(&server)
                .await;
            format!("{}/final.torrent", server.uri())
        };
        Mock::given(method("GET"))
            .and(path("/release.ext"))
            .respond_with(
                ResponseTemplate::new(given["status"].as_u64().unwrap() as u16)
                    .insert_header("Location", location.as_str()),
            )
            .mount(&server)
            .await;

        let transport = IndexerArtifactTransport::new(
            Arc::new(crate::Indexers(Vec::new())),
            Arc::new(NullProxyConfigRepository),
        );
        if !location.starts_with("magnet:") {
            // Harness check: the served bytes are a torrent Scryer accepts, so a
            // red below is about the redirect, not a miscounted bencode length.
            let direct = transport.resolve(None, &location, None).await;
            assert!(
                matches!(direct, Ok(ResolvedDownloadArtifact::TorrentFile { .. })),
                "{id}: MINIMAL_TORRENT does not resolve as a torrent file: {direct:?}"
            );
        }
        let resolved = transport
            .resolve(None, &format!("{}/release.ext", server.uri()), None)
            .await;
        let seen: Vec<String> = server
            .received_requests()
            .await
            .expect("request recording")
            .iter()
            .map(|r| r.url.path().to_string())
            .collect();
        assert!(
            seen.iter().any(|p| p == "/release.ext"),
            "{id}: the mock never saw the release URL (loopback refused?): {resolved:?}"
        );
        let identity = match &resolved {
            Ok(ResolvedDownloadArtifact::Magnet { uri, info_hash_hint }) => {
                accepted_download_submission_identity(AcceptedDownloadIdentityInput {
                    initial_download_id: None,
                    source_kind: Some(DownloadSourceKind::MagnetUri),
                    source_hint: Some(uri),
                    info_hash_hint: info_hash_hint.as_deref(),
                    client_type: Some("qbittorrent"),
                    client_item_id: None,
                    accepted_info_hash: None,
                })
                .download_id
            }
            Ok(ResolvedDownloadArtifact::TorrentFile { info_hash_hint, .. }) => {
                accepted_download_submission_identity(AcceptedDownloadIdentityInput {
                    initial_download_id: None,
                    source_kind: Some(DownloadSourceKind::TorrentFile),
                    source_hint: None,
                    info_hash_hint: info_hash_hint.as_deref(),
                    client_type: Some("qbittorrent"),
                    client_item_id: None,
                    accepted_info_hash: None,
                })
                .download_id
            }
            _ => None,
        };
        let actual = json!({"download_id": {"not_empty": identity.is_some_and(|d| !d.is_empty())}});
        suite.check(id, case["expect"].clone(), actual);
        servers.push(server);
    }
    suite.finish();
}
