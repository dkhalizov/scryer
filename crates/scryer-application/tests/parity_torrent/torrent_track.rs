//! Parity net, torrent area, tracked-download mapping (stream torrent_track).
//!
//! Suites (prefix `scryer-application::parity_torrent::`):
//! - `son_track_resolve`: Sonarr TrackedDownloadServiceFixture,
//!   SON-TORRENT-0109, 0110, 0111 (op `tracked_download.track`; the id set of
//!   that op is asserted).
//! - `rad_track_resolve`: Radarr TrackedDownloadServiceFixture,
//!   RAD-TORRENT-0007, 0008, 0011, 0012 (ops `tracked_download.track` and
//!   `track_then_event`; 0009 and 0010 stay with torrent_tracked.rs).
//!
//! Scryer code under test: `TrackedDownloadService::track`
//! (integration/tracked_downloads.rs:542, pub), which runs `resolve_title`
//! (:1752) and `reconstruct_state` (:1901) on first sight, on the app of
//! `scryer_application::parity_support::completed_download::world` (a download
//! registry resolving the item's wire token, in-memory submissions and
//! catalogue). `track` returning `None` (an item skipped for the cycle) is a
//! harness fault and panics, so a skipped item is never recorded as red.
//!
//! Translation (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | grab history row for the download id (`source_title`, series/movie id, indexer from the Grabbed `data`) | a `DownloadSubmission` on record for the item (qbittorrent / client item id), `title_id` `title-<id>`, `source_title`, `source_provider_name` = the indexer; the queue item carries its canonical id as wire token |
//! | `remote_episode.series_id` / `remote_movie.movie_id` n | `TrackedDownload.title_id == "title-<n>"` |
//! | `remote_episode.parsed_season` | season of `parse_release_metadata(td.source_title)` (the grab's name, which is what Scryer keeps as the parse input) |
//! | `remote_movie.parsed_year` | year of `parse_release_metadata` of the client title |
//! | `remote_*.release.indexer` | `TrackedDownload.indexer` (fork P21) |
//! | no history, latest download history gives the movie (RAD-0012) | no submission; the movie is in the catalogue (monitored, year 1998) and `resolve_title` matches the client title through `monitored_title_matcher` |
//! | `states` [Imported, Downloading] (RAD-0011: latest history DownloadImported, then a new grab) | first track of download A whose durable tracked-state marker says `imported`, then the same torrent grabbed again as a new canonical download B with no marker; the state after each `track` |
//!
//! Not representable, dropped from both sides: `first_episode_id` and
//! `mapped_season` (a tracked download binds a title; episodes are resolved at
//! import from the release name, and there is no scene mapping at track time).
//! SON-TORRENT-0111 (grab title only parses as a special): Scryer takes the
//! title from the submission whatever the name parses to, so only `series_id`
//! and `parsed_season` (0 for a special) are compared.
//!
//! Unmapped (tests: []): see torrent_tracked.rs for 0112..0114 and RAD-0009,
//! 0010.

use scryer_application::parity_support::completed_download::{self as fixture, World, WorldSeed};
use scryer_application::tracked_downloads::{TrackedDownload, TrackedDownloadService};
use scryer_application::{DownloadSubmissionPurpose, SubmissionScope, parse_release_metadata};
use scryer_domain::download_identity::DownloadId;
use scryer_domain::{DownloadQueueItem, DownloadQueueState, MediaFacet};
use scryer_parity::{Suite, corpus};
use serde_json::{Map, Value, json};

const ITEM_ID: &str = "35238";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn queue_item(name: &str, item_id: &str, wire: DownloadId, origin: bool) -> DownloadQueueItem {
    DownloadQueueItem {
        id: "queue-1".to_string(),
        title_id: None,
        episode_id: None,
        title_name: name.to_string(),
        facet: None,
        category: None,
        client_id: "client-1".to_string(),
        client_name: "qBittorrent".to_string(),
        client_type: "qbittorrent".to_string(),
        state: DownloadQueueState::Downloading,
        progress_percent: 10,
        import_transfer_phase: None,
        import_transfer_bytes: None,
        import_transfer_total_bytes: None,
        import_transfer_started_at: None,
        import_transfer_updated_at: None,
        size_bytes: None,
        remaining_seconds: None,
        queued_at: None,
        last_updated_at: None,
        attention_required: false,
        attention_reason_code: None,
        attention_reason: None,
        download_client_item_id: item_id.to_string(),
        download_id: Some(wire.to_wire()),
        import_status: None,
        import_type: None,
        import_error_code: None,
        import_error_message: None,
        imported_at: None,
        delete_status: None,
        delete_error_message: None,
        source_provider: None,
        is_scryer_origin: origin,
        tracked_state: None,
        tracked_status: None,
        tracked_status_messages: vec![],
        tracked_match_type: None,
        seeding: None,
    }
}

/// The grab on record for the case: `(title number, source title, indexer)`.
struct Grab {
    title: u64,
    facet: MediaFacet,
    source_title: String,
    indexer: Option<String>,
}

/// Track `client_title` once through `track`; returns the world, the tracker
/// and the tracked download.
fn track_once(
    client_title: &str,
    grab: Option<&Grab>,
    catalogue: Vec<scryer_domain::Title>,
) -> (World, TrackedDownloadService, TrackedDownload) {
    let mut seed = WorldSeed { titles: catalogue, ..WorldSeed::default() };
    let mut wire = DownloadId::new();
    if let Some(g) = grab {
        let facet = g.facet.as_str();
        let (submission, identity) = fixture::submission_on(
            "qbittorrent",
            ITEM_ID,
            &format!("title-{}", g.title),
            facet,
            &g.source_title,
            g.indexer.as_deref(),
            DownloadSubmissionPurpose::Standard,
            SubmissionScope::Title,
        );
        wire = submission.download_id;
        seed.submissions.push((submission, identity));
    }
    let world = fixture::world(seed);
    let mut tracker = TrackedDownloadService::new();
    let item = queue_item(client_title, ITEM_ID, wire, grab.is_some());
    let rt = rt();
    let outcome = rt
        .block_on(tracker.track(&world.app, item))
        .expect("track skipped the item for this cycle (harness fault)");
    let td = tracker.get_by_download_id(outcome.download_id).expect("tracked").clone();
    if let Some(g) = grab {
        // fixture check: the submission lookup resolves, so a red on a mapped
        // key is about that key and not about a grab Scryer failed to find
        assert_eq!(td.match_type, scryer_domain::TitleMatchType::Submission, "submission not matched");
        assert_eq!(title_number(&td), Some(g.title), "submission title not taken");
    }
    (world, tracker, td)
}

fn title_number(td: &TrackedDownload) -> Option<u64> {
    td.title_id.as_deref()?.strip_prefix("title-")?.parse().ok()
}

fn parsed_season(td: &TrackedDownload) -> Option<u32> {
    parse_release_metadata(td.source_title.as_deref()?)
        .episode
        .and_then(|e| e.season)
}

/// The history row for the download id: (source_title, series/movie id,
/// indexer).
fn history_grab(given: &Value, id_key: &str, facet: MediaFacet) -> Grab {
    let row = &given["history_by_download_id"][ITEM_ID][0];
    Grab {
        title: row[id_key].as_u64().unwrap(),
        facet,
        source_title: row["source_title"].as_str().unwrap().to_string(),
        indexer: row["data"]["indexer"].as_str().map(str::to_string),
    }
}

/// Keep the reference's `remote_*` keys Scryer can answer, answer them.
fn answer(id: &str, expect: &Value, key: &str, td: &TrackedDownload, id_key: &str) -> (Value, Value) {
    let remote = expect[key].as_object().unwrap_or_else(|| panic!("{id}: no {key}"));
    let mut want = Map::new();
    let mut got = Map::new();
    for (k, v) in remote {
        let a = match k.as_str() {
            k if k == id_key => json!(title_number(td)),
            "parsed_season" => json!(parsed_season(td)),
            "parsed_year" => json!(
                parse_release_metadata(&td.client_item.title_name).year
            ),
            "release" => {
                assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["indexer"], "{id}");
                want.insert(k.clone(), v.clone());
                got.insert(k.clone(), json!({"indexer": td.indexer}));
                continue;
            }
            // not representable, see the header
            "first_episode_id" | "mapped_season" => continue,
            other => panic!("{id}: unmapped expect key {key}.{other}"),
        };
        want.insert(k.clone(), v.clone());
        got.insert(k.clone(), a);
    }
    (Value::Object(want), Value::Object(got))
}

#[test]
fn son_track_resolve() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::son_track_resolve") else {
        return;
    };
    let all: Vec<Value> = corpus("corpus/reference/sonarr/torrent/TrackedDownloadServiceFixture.json");
    let cases: Vec<&Value> = all
        .iter()
        .filter(|c| c["input"]["op"] == "tracked_download.track")
        .collect();
    let ids: Vec<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["SON-TORRENT-0109", "SON-TORRENT-0110", "SON-TORRENT-0111"]);
    for c in cases {
        let id = c["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let given = &c["input"]["given"];
        let grab = history_grab(given, "series_id", MediaFacet::Series);
        let title = fixture::title(&format!("title-{}", grab.title), "TV Series", MediaFacet::Series);
        let (_world, _tracker, td) =
            track_once(given["item"]["title"].as_str().unwrap(), Some(&grab), vec![title]);
        let (want, got) = answer(id, &c["expect"], "remote_episode", &td, "series_id");
        suite.check(id, want, got);
    }
    suite.finish();
}

#[test]
fn rad_track_resolve() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::rad_track_resolve") else {
        return;
    };
    let all: Vec<Value> = corpus("corpus/reference/radarr/torrent/TrackedDownloadServiceFixture.json");
    let ids: Vec<&str> = all.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["RAD-TORRENT-0007", "RAD-TORRENT-0008", "RAD-TORRENT-0009", "RAD-TORRENT-0010", "RAD-TORRENT-0011", "RAD-TORRENT-0012"]
    );
    for c in &all {
        let id = c["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let given = &c["input"]["given"];
        let client_title = given["item"]["title"].as_str().unwrap();
        match id {
            "RAD-TORRENT-0007" | "RAD-TORRENT-0008" => {
                let grab = history_grab(given, "movie_id", MediaFacet::Movie);
                let title = fixture::title(&format!("title-{}", grab.title), "A Movie", MediaFacet::Movie);
                let (_w, _t, td) = track_once(client_title, Some(&grab), vec![title]);
                let (want, got) = answer(id, &c["expect"], "remote_movie", &td, "movie_id");
                suite.check(id, want, got);
            }
            "RAD-TORRENT-0012" => {
                // no history: the latest download history names movie 5; Scryer
                // matches the client title against the monitored catalogue
                let movie = given["latest_download_history"][ITEM_ID]["movie_id"].as_u64().unwrap();
                let mut title = fixture::title(&format!("title-{movie}"), "A Movie", MediaFacet::Movie);
                title.year = Some(1998);
                let (_w, _t, td) = track_once(client_title, None, vec![title]);
                let (want, got) = answer(id, &c["expect"], "remote_movie", &td, "movie_id");
                suite.check(id, want, got);
            }
            "RAD-TORRENT-0011" => {
                let movie = given["latest_download_history"][ITEM_ID]["movie_id"].as_u64().unwrap();
                let rt = rt();
                let titles = vec![fixture::title(&format!("title-{movie}"), "A Movie", MediaFacet::Movie)];
                let mut seed = WorldSeed { titles, ..WorldSeed::default() };
                let mut ids = Vec::new();
                for _ in 0..2 {
                    let (submission, identity) = fixture::submission_on(
                        "qbittorrent",
                        ITEM_ID,
                        &format!("title-{movie}"),
                        "movie",
                        "A Movie 1998",
                        None,
                        DownloadSubmissionPurpose::Standard,
                        SubmissionScope::Title,
                    );
                    ids.push(submission.download_id);
                    seed.submissions.push((submission, identity));
                }
                let world = fixture::world(seed);
                // the previous run imported the first grab
                rt.block_on(world.seed_canonical_tracked_state(ids[0], "imported"));
                let mut tracker = TrackedDownloadService::new();
                let mut states = Vec::new();
                for wire in &ids {
                    let item = queue_item(client_title, ITEM_ID, *wire, true);
                    let outcome = rt
                        .block_on(tracker.track(&world.app, item))
                        .expect("track skipped the item (harness fault)");
                    assert_eq!(outcome.download_id, *wire, "{id}: each grab is its own canonical download");
                    states.push(format!("{:?}", tracker.get_by_download_id(*wire).unwrap().state));
                }
                suite.check(id, c["expect"].clone(), json!({"states": states}));
            }
            other => panic!("{other}: not mapped by this suite"),
        }
    }
    suite.finish();
}
