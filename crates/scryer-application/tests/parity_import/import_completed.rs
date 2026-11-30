//! Parity net, import area, stream `import_completed`: the completed-download
//! readiness check of CompletedDownloadService (ProcessFixture, SON-IMPORT-0011
//! to 0020) and the "completed download handling" setting (SON/RAD-IMPORT-5001),
//! run through the P53 seam (`scryer_application::parity_support`): an
//! `AppUseCase` on in-memory repositories and
//! `import::completed_download::check` on a tracked download.
//!
//! Suites (all `scryer-application::parity_import::<fn>`) and ids:
//! - `son_import_completed`: SON-IMPORT-0011..0020 and SON-IMPORT-5001.
//! - `rad_import_completed`: RAD-IMPORT-5001.
//!
//! Scryer code under test: `import::completed_download::check` (check.rs:9):
//! the client-state gate (:21), the category admission gate (:133), the path
//! gate (:176), the title-identity proof (:218) and the auto-import gating
//! (:276); a download that passes them all becomes `ImportPending`.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | `expect.state: ImportPending` / `state_is_not: ImportPending` | `td.state == ImportPending` is true / false after `check`; both sides are the object `{import_pending}` |
//! | item `status` Downloading / Failed / Queued / Paused / Warning / Completed | `DownloadQueueState` of the same name on the tracked download (the client's state) |
//! | item `output_path: null` | the client's completed record has an empty `dest_dir` |
//! | a grab in the download's history (the download is Scryer's own) | tracked download with Scryer origin and a `Submission` match on a library title |
//! | no grab in the history (a foreign download the client holds) | observation: no Scryer origin, `TitleParse` match; it is admitted only by a known download category (Scryer's `series` default), see 0016 / 0017 |
//! | category `Category1` / `tv` on an observation | `series`, the default category of the series facet (Scryer admits only categories it knows); a `null` category stays absent |
//! | series lookup finds the series (`"*": "S"`) | the library holds the title `Drone` with season 1 episode 1 |
//! | series lookup finds nothing (`null`) | the library has no matching title; the observation names no title |
//! | 0019: grab history names a series the lookup cannot find | the grab's title (`Submission`) is no longer in the library |
//! | 5001 `enableCompletedDownloadHandling` on / off | a completed grab becomes `ImportPending` / stays `Downloading`; Scryer has no setting, so the value read from the captured JSON is compared against the one behaviour it has |
//!
//! Self-checks: the same grab scenario with a Completed client state is
//! `ImportPending` (so the not-ready cases are not a constant), and the same
//! scenario with a client state that is not Completed stays `Downloading`
//! (so the ready case is not a constant).
//!
//! Ignored keys: `download_client` (one client), `history_for_download_id`
//! beyond its emptiness, `series_lookup` keys (the lookup is the library),
//! `process_path_results` of 0019 (no import runs; the case asserts the
//! check), `note`.
//!
//! Unmapped (tests: []), with reasons:
//! - SON-IMPORT-0001..0010 (ImportFixture): the reference stubs the per-file
//!   decision (`process_path_results`: approved / rejected / skipped per
//!   file). Scryer decides each file inside `import_completed_download_for_tracked`
//!   from real files, a file importer and the media-file repository; the
//!   fixture app has no media-file or import read-back and no way to make a
//!   chosen file approved or rejected, so the outcome would not follow the
//!   case.
//! - SON-IMPORT-0046 and RAD-IMPORT-0045 (archive-only folder): see
//!   import_seam; the archive path starts extraction first (series_movie.rs:698)
//!   and needs an extractor port.

use scryer_application::parity_support::{check, completed_download as fixture};
use scryer_domain::{DownloadQueueState, MediaFacet, TitleMatchType, TrackedDownloadState};
use scryer_parity::Suite;
use serde_json::{Value, json};

use super::{ConfigCheck, run_config};

const SON_FILE: &str =
    "corpus/reference/sonarr/import/Download.CompletedDownloadServiceTests.ProcessFixture.json";

fn release_of(facet: &MediaFacet) -> &'static str {
    match facet {
        MediaFacet::Movie => "Drone.2012.1080p.WEB-DL",
        _ => "Drone.S01E01.HDTV",
    }
}

#[derive(Clone, Copy)]
enum Origin {
    /// Scryer's own grab: Scryer origin, `Submission` match, the title exists.
    Grab,
    /// A grab whose title is no longer in the library.
    GrabOfMissingTitle,
    /// A foreign download: observation with a title match from the release name.
    Observed,
}

struct Scenario {
    origin: Origin,
    client_state: DownloadQueueState,
    /// Category of the client's item and of its completed record.
    category: Option<&'static str>,
    dest_dir_empty: bool,
    /// Whether the library holds the title the release name parses to.
    library_has_title: bool,
}

impl Scenario {
    fn grab() -> Self {
        Self {
            origin: Origin::Grab,
            client_state: DownloadQueueState::Completed,
            category: None,
            dest_dir_empty: false,
            library_has_title: true,
        }
    }
}

fn run_check(scenario: &Scenario, facet: MediaFacet) -> TrackedDownloadState {
    let release = release_of(&facet);
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join(format!("{release}.mkv")), b"video").expect("fixture video");
    let dest = if scenario.dest_dir_empty {
        String::new()
    } else {
        dir.path().to_string_lossy().into_owned()
    };
    let mut completed = fixture::completed_download("label", &dest, scenario.category);
    completed.release_name = Some(release.to_string());
    let has_title = scenario.library_has_title && !matches!(scenario.origin, Origin::GrabOfMissingTitle);
    let (mut titles, mut collections, mut episodes) = (vec![], vec![], vec![]);
    if has_title {
        titles.push(fixture::title("title-1", "Drone", facet.clone()));
        if facet != MediaFacet::Movie {
            collections.push(fixture::collection("coll-1", "title-1", "1"));
            episodes.push(fixture::episode("ep-1", "title-1", "coll-1", "1", "1"));
        }
    }
    let app = fixture::app(titles, collections, episodes, vec![completed], vec![]);
    let mut td = fixture::tracked_download("title-1", facet.as_str(), release);
    td.client_item.state = scenario.client_state;
    td.client_item.category = scenario.category.map(str::to_string);
    match scenario.origin {
        Origin::Grab => {}
        Origin::GrabOfMissingTitle => td.title_id = Some("title-gone".to_string()),
        Origin::Observed => {
            td.client_item.is_scryer_origin = false;
            td.match_type = TitleMatchType::TitleParse;
            if !has_title {
                td.title_id = None;
                td.client_item.title_id = None;
            }
        }
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(check(&app, &mut td));
    td.state
}

fn import_pending(scenario: &Scenario, facet: MediaFacet) -> bool {
    run_check(scenario, facet) == TrackedDownloadState::ImportPending
}

fn self_check() {
    assert!(
        import_pending(&Scenario::grab(), MediaFacet::Series),
        "control: a completed grab is ImportPending"
    );
    let waiting = Scenario { client_state: DownloadQueueState::Downloading, ..Scenario::grab() };
    assert!(!import_pending(&waiting, MediaFacet::Series), "control: not completed is not ready");
}

fn reference_state(client_status: &str) -> DownloadQueueState {
    match client_status {
        "Completed" => DownloadQueueState::Completed,
        "Downloading" => DownloadQueueState::Downloading,
        "Failed" => DownloadQueueState::Failed,
        "Queued" => DownloadQueueState::Queued,
        "Paused" => DownloadQueueState::Paused,
        "Warning" => DownloadQueueState::Warning,
        other => panic!("unknown item status {other}"),
    }
}

/// The scenario of a ProcessFixture case; `None` leaves the case unmapped.
fn scenario_of(id: &str, given: &Value) -> Option<Scenario> {
    let item = &given["tracked_download"]["item"];
    let client_state = reference_state(item["status"].as_str()?);
    let mut scenario = Scenario { client_state, ..Scenario::grab() };
    match id {
        // Not a Completed client state / empty output path: a grab of ours.
        "SON-IMPORT-0011" | "SON-IMPORT-0012" | "SON-IMPORT-0013" | "SON-IMPORT-0014"
        | "SON-IMPORT-0015" => {}
        "SON-IMPORT-0018" => {
            assert!(item["output_path"].is_null());
            scenario.dest_dir_empty = true;
        }
        // No grab in the history: only a known category admits the download.
        "SON-IMPORT-0016" => {
            assert!(item["category"].is_null());
            scenario.origin = Origin::Observed;
        }
        "SON-IMPORT-0017" => {
            scenario.origin = Origin::Observed;
            scenario.category = Some("series");
        }
        "SON-IMPORT-0020" => {
            scenario.origin = Origin::Observed;
            scenario.category = Some("series");
            scenario.library_has_title = false;
        }
        "SON-IMPORT-0019" => scenario.origin = Origin::GrabOfMissingTitle,
        _ => return None,
    }
    Some(scenario)
}

#[test]
fn son_import_completed() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::son_import_completed")
    else {
        return;
    };
    self_check();
    let cases: Vec<Value> = scryer_parity::corpus(SON_FILE);
    for case in &cases {
        let id = case["id"].as_str().expect("case id");
        if !suite.wants(id) {
            continue;
        }
        let Some(scenario) = scenario_of(id, &case["input"]["given"]) else { continue };
        let expect = &case["expect"];
        let expected_pending = match (expect.get("state"), expect.get("state_is_not")) {
            (Some(state), None) => {
                assert_eq!(state, "ImportPending", "{id}");
                true
            }
            (None, Some(state)) => {
                assert_eq!(state, "ImportPending", "{id}");
                false
            }
            other => panic!("{id}: unexpected expect {other:?}"),
        };
        suite.check(
            id,
            json!({ "import_pending": expected_pending }),
            json!({ "import_pending": import_pending(&scenario, MediaFacet::Series) }),
        );
    }
    run_config(&mut suite, "sonarr", &[("SON-IMPORT-5001", handling_check_series as ConfigCheck)]);
    suite.finish();
}

#[test]
fn rad_import_completed() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::rad_import_completed")
    else {
        return;
    };
    self_check();
    run_config(&mut suite, "radarr", &[("RAD-IMPORT-5001", handling_check_movie as ConfigCheck)]);
    suite.finish();
}

/// downloadclientconfig.json `enableCompletedDownloadHandling`.
fn handling_enabled(app: &str) -> bool {
    let config: Value =
        scryer_parity::corpus(&format!("corpus/captured/{app}/config/downloadclientconfig.json"));
    config["enableCompletedDownloadHandling"]
        .as_bool()
        .expect("enableCompletedDownloadHandling")
}

fn handling_check(app: &str, facet: MediaFacet) -> (Value, Value) {
    (
        json!({ "completed_grab_is_import_pending": handling_enabled(app) }),
        json!({ "completed_grab_is_import_pending": import_pending(&Scenario::grab(), facet) }),
    )
}

fn handling_check_series(app: &str) -> (Value, Value) {
    handling_check(app, MediaFacet::Series)
}

fn handling_check_movie(app: &str) -> (Value, Value) {
    handling_check(app, MediaFacet::Movie)
}
