//! Parity net, torrent area, failed downloads (stream torrent_failed).
//!
//! Suites (prefix `scryer-application::parity_torrent::`):
//! - `son_failed_process`: Sonarr FailedDownloadService.ProcessFailedFixture,
//!   SON-TORRENT-0098, 0099 (op `failed_download.process_failed`; id set
//!   asserted).
//! - `torrent_failed_redownload`: SON-TORRENT-5004, RAD-TORRENT-5004 (config
//!   `downloadclientconfig.json#autoRedownloadFailed`).
//! - `qbt_stall_timeout`: QBT-TORRENT-5021 (sweeper stall rule,
//!   `torrent-sweeper.json#rules/stall`).
//! - `qbt_stall_failure_path`: QBT-TORRENT-5023 (sweeper removal rule,
//!   `torrent-sweeper.json#rules/remove`).
//!
//! Scryer code under test:
//! - `failed_download_handler::process_failed` (import/failed_download.rs:48)
//!   on the app of `scryer_application::parity_support::completed_download`
//!   (`world`: in-memory repositories whose domain events, blocklist, scope
//!   rows and tracked-state markers can be read back). The grab on record is a
//!   `DownloadSubmission` for client-1 / nzbget / dl-1; the failure path then
//!   runs `process_download_failure_with_cleanup_intent`
//!   (acquisition/workflow/client_snapshot.rs:1173): blocklist row, a
//!   `DownloadFailed` domain event, the wanted scope reopened (a `Grabbed` row
//!   becomes `wanted`), and the durable `failed` tracked-state marker that
//!   schedules cleanup.
//! - `TrackedDownloadService::fail_stalled_torrents_for_client`
//!   (integration/tracked_downloads.rs:1231, fork P3, D65), the torrent stall
//!   rule. Torrents enter the service through `restore_cleanup_download`.
//!
//! Translation, ProcessFailed (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | tracked state FailedPending, download status Failed | `TrackedDownload.state` FailedPending, `client_item.state` Failed |
//! | `grabbed_history_count` 2 | a `DownloadSubmission` on record (Scryer-origin item), scope `Episode(ep-1)`, plus a `Grabbed` scope row for the same episode and release |
//! | `expect.state` Failed | `format!("{:?}", td.state)` |
//! | `expect.download_failed_events` | number of `DownloadFailed` domain events |
//! | `expect.event_has_tracked_download` | the event names the tracked download: `download_id` equals the client item id and `client_id` the tracked download's client. The event's `canonical_download_id` is always `None` at emission (client_snapshot.rs:340), so the client job identity is what it carries |
//!
//! Self-check against a vacuous green: the same failure with no submission on
//! record must end `Downloading` with the not-grabbed warning and no event
//! (the gate is real), asserted for every case.
//!
//! Translation, redownload config (SON/RAD-TORRENT-5004): expected values are
//! the captured `autoRedownloadFailed` and `autoRedownloadFailedFromInteractiveSearch`
//! (both true). Scryer: an automatic grab (purpose Standard) that fails has
//! its scope reopened (wanted) so a replacement is searched; an interactive
//! grab (purpose OperatorQueued) reopens the same way (fork P58; it used to be
//! recorded without reacquisition). RAD-TORRENT-5004 also states "always
//! blocklisted": the automatic failure writes a blocklist row.
//!
//! Translation, stall (QBT-TORRENT-5021/5023). The sweeper marks a torrent
//! doomed when its state is in `states` and its progress has not grown for
//! `stall_s` (default Scryer timeout: `TORRENT_STALL_TIMEOUT_MINUTES_DEFAULT`),
//! and any other state, any progress or a disconnected qBittorrent resets its
//! clock. The qBittorrent states reach Scryer through the out-of-tree plugin,
//! so the table below is an assumption: downloading, forcedDL, metaDL,
//! forcedMetaDL -> `DownloadQueueState::Downloading`; stalledDL, missingFiles
//! -> `Warning`; queuedDL -> `Queued`; pausedDL, stoppedDL -> `Paused`;
//! uploading, stalledUP, forcedUP -> `Completed` (at 100 %). Progress is a
//! whole percent in Scryer. Not representable: the sweeper's
//! `connection_status` input. Scryer's counterpart is the outage guard (two or
//! more eligible torrents, none growing: nobody fails, clocks restart),
//! checked with two torrents; a lone torrent has no outage signal and fails.
//! 5023: after the stall, the failure path runs for the doomed torrent:
//! `removed_from_client` is the durable `failed` marker that schedules cleanup
//! (the removal itself still depends on the "remove failed" policy and the
//! seeding gate, so this half is weak), `blocklisted` a blocklist row,
//! `skip_redownload` false is the scope reopened.
//!
//! Ignored input keys: `download_item.output_path`, `remote_episode.episode_ids`
//! (Scryer binds `title_id`), `note`.

use chrono::{DateTime, Duration, Utc};
use scryer_application::parity_support::completed_download::{
    self as fixture, World, WorldSeed,
};
use scryer_application::tracked_downloads::{TrackedDownload, TrackedDownloadService};
use scryer_application::{
    DownloadSubmissionPurpose, SubmissionScope, TORRENT_STALL_TIMEOUT_MINUTES_DEFAULT,
    failed_download_handler,
};
use scryer_domain::download_identity::DownloadId;
use scryer_domain::{DownloadQueueState, MediaFacet, TrackedDownloadState};
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

const RELEASE: &str = "Drone.S01E01.HDTV";

/// A world with a series, one episode, and (when `grabbed`) the grab on record
/// with a `Grabbed` scope row; plus a tracked download of it that failed.
fn failed_world(grabbed: bool, purpose: DownloadSubmissionPurpose) -> (World, TrackedDownload) {
    let mut seed = WorldSeed {
        titles: vec![fixture::title("title-1", "Drone", MediaFacet::Series)],
        collections: vec![fixture::collection("season-1", "title-1", "1")],
        episodes: vec![fixture::episode("ep-1", "title-1", "season-1", "1", "1")],
        ..WorldSeed::default()
    };
    if grabbed {
        seed.submissions.push(fixture::submission(
            "title-1",
            "series",
            RELEASE,
            Some("MyIndexer"),
            purpose,
            SubmissionScope::Episode { episode_id: "ep-1".to_string() },
        ));
        seed.scope_rows
            .push(fixture::grabbed_scope_row("wanted-1", "title-1", Some("ep-1"), RELEASE));
    }
    let mut td = fixture::tracked_download("title-1", "series", RELEASE);
    td.client_item.state = DownloadQueueState::Failed;
    td.state = TrackedDownloadState::FailedPending;
    (fixture::world(seed), td)
}

#[test]
fn son_failed_process() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::son_failed_process") else {
        return;
    };
    let all: Vec<Value> = corpus("corpus/reference/sonarr/torrent/FailedDownloadService.ProcessFailedFixture.json");
    let cases: Vec<Value> = all
        .into_iter()
        .filter(|c| c["input"]["op"] == "failed_download.process_failed")
        .collect();
    let ids: Vec<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["SON-TORRENT-0098", "SON-TORRENT-0099"]);
    let rt = rt();
    for c in &cases {
        let id = c["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        assert_eq!(c["input"]["given"]["tracked_state"], "FailedPending");
        assert!(c["input"]["given"]["grabbed_history_count"].as_u64().unwrap() > 0);

        // twin: no grab on record
        let (twin_world, mut twin) = failed_world(false, DownloadSubmissionPurpose::Standard);
        rt.block_on(failed_download_handler::process_failed(&twin_world.app, &mut twin));
        assert_eq!(twin.state, TrackedDownloadState::Downloading, "{id} self-check: state");
        assert!(!twin.status_messages.is_empty(), "{id} self-check: not-grabbed warning");
        assert!(rt.block_on(twin_world.failed_events()).is_empty(), "{id} self-check: events");

        let (world, mut td) = failed_world(true, DownloadSubmissionPurpose::Standard);
        rt.block_on(failed_download_handler::process_failed(&world.app, &mut td));
        let events = rt.block_on(world.failed_events());
        let expect = c["expect"].as_object().unwrap();
        let mut actual = serde_json::Map::new();
        for k in expect.keys() {
            let a = match k.as_str() {
                "state" => json!(format!("{:?}", td.state)),
                "download_failed_events" => json!(events.len()),
                "event_has_tracked_download" => json!(events.iter().any(|e| {
                    e.download_id.as_deref() == Some(td.client_item.download_client_item_id.as_str())
                        && e.client_id.as_deref() == Some(td.client_id.as_str())
                })),
                other => panic!("{id}: unmapped expect key {other}"),
            };
            actual.insert(k.clone(), a);
        }
        suite.check(id, c["expect"].clone(), Value::Object(actual));
    }
    suite.finish();
}

/// (scope reopened for a re-search, blocklist row written) for one failed
/// grab of `purpose`. fork (P66): a record-only failure also leaves the scope
/// `wanted`, so "reopened" also needs the pass to have asked for a re-search.
fn redownload(purpose: DownloadSubmissionPurpose, skip_reacquire: bool) -> (bool, bool) {
    let rt = rt();
    let (world, mut td) = failed_world(true, purpose);
    td.skip_reacquire_on_failure = skip_reacquire;
    rt.block_on(failed_download_handler::process_failed(&world.app, &mut td));
    assert_eq!(td.state, TrackedDownloadState::Failed, "the failure path ran");
    let reopened = rt.block_on(world.scope_status("wanted-1")).as_deref() == Some("wanted")
        && world.research_requested();
    let blocklisted = !rt.block_on(world.blocklisted()).is_empty();
    (reopened, blocklisted)
}

/// fork (P66): harness self-check, run with or without a corpus. A failure
/// recorded without reacquisition leaves the scope `wanted` but asks for no
/// re-search, and must not read as a redownload.
#[test]
fn torrent_failed_redownload_tells_record_only_apart() {
    let rt = rt();
    let (world, mut td) = failed_world(true, DownloadSubmissionPurpose::Standard);
    td.skip_reacquire_on_failure = true;
    rt.block_on(failed_download_handler::process_failed(&world.app, &mut td));
    assert_eq!(rt.block_on(world.scope_status("wanted-1")).as_deref(), Some("wanted"));
    assert!(!world.research_requested());
    assert!(!redownload(DownloadSubmissionPurpose::Standard, true).0);
}

#[test]
fn torrent_failed_redownload() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::torrent_failed_redownload") else {
        return;
    };
    let automatic = redownload(DownloadSubmissionPurpose::Standard, false);
    let interactive = redownload(DownloadSubmissionPurpose::OperatorQueued, false);
    // harness check: the automatic path reopens, so a red below is about the interactive half
    assert!(automatic.0, "the automatic grab's scope must reopen (fixture check)");
    for (id, app) in [("SON-TORRENT-5004", "sonarr"), ("RAD-TORRENT-5004", "radarr")] {
        if !suite.wants(id) {
            continue;
        }
        let config: Value = corpus(&format!("corpus/captured/{app}/config/downloadclientconfig.json"));
        let mut expected = json!({
            "autoRedownloadFailed": config["autoRedownloadFailed"],
            "autoRedownloadFailedFromInteractiveSearch": config["autoRedownloadFailedFromInteractiveSearch"],
        });
        let mut actual = json!({
            "autoRedownloadFailed": automatic.0,
            "autoRedownloadFailedFromInteractiveSearch": interactive.0,
        });
        if app == "radarr" {
            // "always blocklisted" is in the entry's behaviour text
            expected["blocklisted"] = json!(true);
            actual["blocklisted"] = json!(automatic.1);
        }
        suite.check(id, expected, actual);
    }
    suite.finish();
}

// ---- stall recovery -------------------------------------------------------

fn stall_rule() -> (i64, Vec<String>) {
    let sweeper: Value = corpus("corpus/captured/qbittorrent/config/torrent-sweeper.json");
    let stall = &sweeper["rules"]["stall"];
    (
        stall["stall_s"].as_i64().expect("stall_s"),
        stall["states"]
            .as_array()
            .expect("states")
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect(),
    )
}

/// qBittorrent state -> Scryer client state (assumption, see the header).
fn scryer_state(qbit: &str) -> DownloadQueueState {
    match qbit {
        "downloading" | "forcedDL" | "metaDL" | "forcedMetaDL" => DownloadQueueState::Downloading,
        "stalledDL" | "missingFiles" => DownloadQueueState::Warning,
        "queuedDL" => DownloadQueueState::Queued,
        "pausedDL" | "stoppedDL" => DownloadQueueState::Paused,
        "uploading" | "stalledUP" | "forcedUP" => DownloadQueueState::Completed,
        other => panic!("unmapped qBittorrent state {other}"),
    }
}

fn torrent(name: &str, state: DownloadQueueState, progress: u8) -> TrackedDownload {
    let mut td = fixture::tracked_download("title-1", "series", name);
    td.client_item.state = state;
    td.client_item.progress_percent = progress;
    td.client_item.is_scryer_origin = true;
    td.state = TrackedDownloadState::Downloading;
    td
}

fn timeout() -> Option<Duration> {
    Some(Duration::minutes(TORRENT_STALL_TIMEOUT_MINUTES_DEFAULT))
}

/// One torrent seen at `t0`, then at each `(offset_s, progress)`; the
/// outcome is whether it was failed at the last look.
fn failed_at(state: DownloadQueueState, looks: &[(i64, u8)]) -> bool {
    let t0: DateTime<Utc> = Utc::now();
    let mut tracker = TrackedDownloadService::new();
    let td = torrent("stall-one", state, 40);
    let id = td.download_id;
    tracker.restore_cleanup_download(td);
    assert!(tracker.fail_stalled_torrents_for_client(&[id], t0, timeout()).is_empty());
    let mut failed = false;
    for (offset, progress) in looks {
        tracker.get_mut_by_download_id(id).expect("tracked").client_item.progress_percent = *progress;
        failed = !tracker
            .fail_stalled_torrents_for_client(&[id], t0 + Duration::seconds(*offset), timeout())
            .is_empty();
    }
    failed
}

#[test]
fn qbt_stall_timeout() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::qbt_stall_timeout") else {
        return;
    };
    let (stall_s, stuck) = stall_rule();
    let before = stall_s - 60;
    let after = stall_s + 60;

    // every stuck state: not doomed just before the timeout, doomed just after
    let mut stuck_actual = serde_json::Map::new();
    let mut stuck_expected = serde_json::Map::new();
    for state in &stuck {
        let s = scryer_state(state);
        stuck_actual.insert(
            state.clone(),
            json!([failed_at(s, &[(before, 40)]), failed_at(s, &[(after, 40)])]),
        );
        stuck_expected.insert(state.clone(), json!([false, true]));
    }
    // any other state: never, even long after
    let others = ["queuedDL", "pausedDL", "stoppedDL"];
    let other_actual: Vec<bool> = others
        .iter()
        .map(|s| failed_at(scryer_state(s), &[(after * 3, 40)]))
        .collect();
    // progress growth resets the clock: grew at `before`, so not doomed at
    // `after`, doomed one timeout after the growth
    let grew = [
        failed_at(DownloadQueueState::Downloading, &[(before, 41), (after, 41)]),
        failed_at(DownloadQueueState::Downloading, &[(before, 41), (before + after, 41)]),
    ];
    // outage guard: two torrents, nothing growing -> nobody fails
    let outage = {
        let t0 = Utc::now();
        let mut tracker = TrackedDownloadService::new();
        let ids: Vec<DownloadId> = ["outage-a", "outage-b"]
            .iter()
            .map(|n| {
                let td = torrent(n, DownloadQueueState::Downloading, 40);
                let id = td.download_id;
                tracker.restore_cleanup_download(td);
                id
            })
            .collect();
        tracker.fail_stalled_torrents_for_client(&ids, t0, timeout());
        tracker
            .fail_stalled_torrents_for_client(&ids, t0 + Duration::seconds(after * 2), timeout())
            .len()
    };

    let expected = json!({
        "stuck_states": stuck_expected,
        "other_states_fail": [false, false, false],
        "growth_resets_clock": [false, true],
        "disconnected_fails": 0,
    });
    let actual = json!({
        "stuck_states": stuck_actual,
        "other_states_fail": other_actual,
        "growth_resets_clock": grew,
        "disconnected_fails": outage,
    });
    if suite.wants("QBT-TORRENT-5021") {
        suite.check("QBT-TORRENT-5021", expected, actual);
    }
    suite.finish();
}

#[test]
fn qbt_stall_failure_path() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::qbt_stall_failure_path") else {
        return;
    };
    let rt = rt();
    let (stall_s, _) = stall_rule();
    let (world, _) = failed_world(true, DownloadSubmissionPurpose::Standard);
    let t0 = Utc::now();
    let mut tracker = TrackedDownloadService::new();
    let td = torrent(RELEASE, DownloadQueueState::Downloading, 40);
    let id = td.download_id;
    tracker.restore_cleanup_download(td);
    tracker.fail_stalled_torrents_for_client(&[id], t0, timeout());
    let doomed = tracker.fail_stalled_torrents_for_client(&[id], t0 + Duration::seconds(stall_s + 60), timeout());
    assert_eq!(doomed, [id], "the torrent stalled (fixture check)");
    let mut td = tracker.get_by_download_id(id).expect("tracked").clone();
    assert_eq!(td.state, TrackedDownloadState::FailedPending);
    rt.block_on(failed_download_handler::process_failed(&world.app, &mut td));

    let markers = rt.block_on(world.tracked_state_markers());
    let actual = json!({
        "removed_from_client": markers.iter().any(|(item, state)| item == "dl-1" && state == "failed"),
        "blocklisted": !rt.block_on(world.blocklisted()).is_empty(),
        "skip_redownload": rt.block_on(world.scope_status("wanted-1")).as_deref() != Some("wanted"),
    });
    // from the sweeper's DELETE ...?removeFromClient=true&blocklist=true&skipRedownload=false
    let sweeper: Value = corpus("corpus/captured/qbittorrent/config/torrent-sweeper.json");
    let path = sweeper["rules"]["remove"]["path"].as_str().expect("remove path");
    let flag = |name: &str| -> bool {
        let query = path.split_once('?').expect("query").1;
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
            .unwrap_or_else(|| panic!("{name} missing in {path}"))
            == "true"
    };
    let expected = json!({
        "removed_from_client": flag("removeFromClient"),
        "blocklisted": flag("blocklist"),
        "skip_redownload": flag("skipRedownload"),
    });
    if suite.wants("QBT-TORRENT-5023") {
        suite.check("QBT-TORRENT-5023", expected, actual);
    }
    suite.finish();
}
