//! Parity net, scan area, stream "scan_files" (P54, groups maintenance-22 and
//! maintenance-23): what a title scan does to folders and to monitoring, driven
//! through `AppUseCase::scan_title_library` on in-memory repositories (P53 seam
//! `parity_support::scan`, `lib_tests/parity_scan.rs`). Private entries read
//! their values from `corpus/captured/<app>/config/mediamanagement.json` at run
//! time; this file holds none.
//!
//! Suites:
//! - `son_scan_folders`: SON-SCAN-0004 (ScanFixture.json, `DiskScanService.Scan`,
//!   `create_empty_series_folders` false), SON-SCAN-5004
//!   (`createEmptySeriesFolders`).
//! - `rad_scan_folders`: RAD-SCAN-5004 (`deleteEmptyFolders`), RAD-SCAN-5005
//!   (`createEmptyMovieFolders`).
//! - `son_scan_unmonitor`: SON-SCAN-5005 (`autoUnmonitorPreviouslyDownloadedEpisodes`).
//! - `rad_scan_unmonitor`: RAD-SCAN-5003 (`autoUnmonitorPreviouslyDownloadedMovies`).
//!
//! Translation, reference -> Scryer:
//!
//! | Reference | Scryer |
//! |---|---|
//! | `CreateFolder(series.Path)` count n (0004) | a directory for the series exists after the scan: `n > 0` |
//! | `createEmpty{Series,Movie}Folders` | a title that is added, then scanned, has a directory in the library root: equals the setting. 0004: the series' stored folder does not exist (a sibling folder does), the scan runs, and the series folder is created or not |
//! | `deleteEmptyFolders` | an existing empty movie folder is gone after the title scan: equals the setting |
//! | `autoUnmonitorPreviouslyDownloaded{Movies,Episodes}` | the movie (episode) whose tracked file was deleted from disk is unmonitored by the next title scan: equals the setting. The scenario also requires the tracked row to be retired, so a scan that did nothing cannot pass for "left monitored" |
//!
//! The "deleted for a reason other than upgrade" half of RAD-SCAN-5003 (an
//! upgrade replacement must not unmonitor) is not staged: an upgrade goes
//! through import, not the scan.
//!
//! Known red (D29, D98): SON-SCAN-5005 is red when the setting is on, because
//! Scryer unmonitors a movie whose file vanished at rescan but leaves an
//! episode monitored (title_scan.rs `cleanup_missing_movie_title_records`
//! has no episodic counterpart; ledger D98).
//!
//! Unmapped (tests: []): SON-SCAN-5003, RAD-SCAN-5001 (`rescanAfterRefresh`
//! 'always'): the rescan after a refresh is the background refresh probe
//! (library/scan/refresh.rs), gated by `title_ready_for_background_refresh`
//! and counted nowhere the scanner double exposes; staging it needs the refresh
//! job with a metadata gateway and a counting scanner.

use scryer_application::parity_support::scan::Scan;
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

fn config(app: &str) -> Value {
    corpus(&format!("corpus/captured/{app}/config/mediamanagement.json"))
}

/// Runs a scenario on a fresh runtime; a panic in the fixture comes back as
/// text, so one case cannot take the suite down with it.
fn run<F: std::future::Future>(fut: F) -> Result<F::Output, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(fut)
    }))
    .map_err(|p| {
        p.downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".to_string())
    })
}

/// `scan_title`'s outcome as a compared value: `true` when the scan ran
/// (an errored scan must not pass as "nothing happened").
fn scan_ran(result: &Result<(), String>) -> bool {
    result.is_ok()
}

#[test]
fn son_scan_folders() {
    let Some(mut suite) = Suite::open("scryer-application::parity_scan::son_scan_folders") else { return };
    let id = "SON-SCAN-0004";
    if suite.wants(id) {
        let cases: Vec<Value> =
            corpus("corpus/reference/sonarr/scan/MediaFiles.DiskScanServiceTests.ScanFixture.json");
        let case = cases.iter().find(|c| c["id"] == id).expect("case");
        let calls = case["expect"]["calls"]["CreateFolder(series.Path)"].as_i64().unwrap();
        match run(async {
            let scan = Scan::new(MediaFacet::Series).await;
            scan.add_other_folder("OtherSeries");
            let title = scan.add_title("Parity Series", Some("Parity Series"), false).await;
            let scanned = scan.scan_title(&title).await;
            (scan_ran(&scanned), scan.folder_exists("Parity Series"))
        }) {
            Ok((ran, created)) => suite.check(
                id,
                json!({"scan_ran": true, "series_folder_created": calls > 0}),
                json!({"scan_ran": ran, "series_folder_created": created}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    let id = "SON-SCAN-5004";
    if suite.wants(id) {
        let on = config("sonarr")["createEmptySeriesFolders"].as_bool().expect("createEmptySeriesFolders");
        match run(async {
            let scan = Scan::new(MediaFacet::Series).await;
            let title = scan.add_title("Parity Series", None, false).await;
            let scanned = scan.scan_title(&title).await;
            (scan_ran(&scanned), !scan.root_dirs().is_empty())
        }) {
            Ok((ran, created)) => suite.check(
                id,
                json!({"scan_ran": true, "folder_created": on}),
                json!({"scan_ran": ran, "folder_created": created}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    suite.finish();
}

#[test]
fn rad_scan_folders() {
    let Some(mut suite) = Suite::open("scryer-application::parity_scan::rad_scan_folders") else { return };
    let id = "RAD-SCAN-5005";
    if suite.wants(id) {
        let on = config("radarr")["createEmptyMovieFolders"].as_bool().expect("createEmptyMovieFolders");
        match run(async {
            let scan = Scan::new(MediaFacet::Movie).await;
            let title = scan.add_title("Parity Movie", None, false).await;
            let scanned = scan.scan_title(&title).await;
            (scan_ran(&scanned), !scan.root_dirs().is_empty())
        }) {
            Ok((ran, created)) => suite.check(
                id,
                json!({"scan_ran": true, "folder_created": on}),
                json!({"scan_ran": ran, "folder_created": created}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    let id = "RAD-SCAN-5004";
    if suite.wants(id) {
        let on = config("radarr")["deleteEmptyFolders"].as_bool().expect("deleteEmptyFolders");
        match run(async {
            let scan = Scan::new(MediaFacet::Movie).await;
            let title = scan.add_title("Parity Movie", Some("Parity Movie (2026)"), true).await;
            let scanned = scan.scan_title(&title).await;
            (scan_ran(&scanned), !scan.folder_exists("Parity Movie (2026)"))
        }) {
            Ok((ran, deleted)) => suite.check(
                id,
                json!({"scan_ran": true, "empty_folder_deleted": on}),
                json!({"scan_ran": ran, "empty_folder_deleted": deleted}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    suite.finish();
}

#[test]
fn rad_scan_unmonitor() {
    let Some(mut suite) = Suite::open("scryer-application::parity_scan::rad_scan_unmonitor") else { return };
    let id = "RAD-SCAN-5003";
    if suite.wants(id) {
        let on = config("radarr")["autoUnmonitorPreviouslyDownloadedMovies"]
            .as_bool()
            .expect("autoUnmonitorPreviouslyDownloadedMovies");
        match run(async {
            let scan = Scan::new(MediaFacet::Movie).await;
            let title = scan.add_title("Parity Movie", Some("Parity Movie (2026)"), true).await;
            let path = scan.add_movie_file(&title, "Parity Movie (2026)", "Parity Movie (2026) - 1080p.mkv").await;
            scan.remove_file(&path);
            let scanned = scan.scan_title(&title).await;
            (scanned.is_ok() && scan.tracked_files(&title).await == 0, scan.title_monitored(&title).await == Some(false))
        }) {
            Ok((retired, unmonitored)) => suite.check(
                id,
                json!({"tracked_row_retired": true, "unmonitored": on}),
                json!({"tracked_row_retired": retired, "unmonitored": unmonitored}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    suite.finish();
}

#[test]
fn son_scan_unmonitor() {
    let Some(mut suite) = Suite::open("scryer-application::parity_scan::son_scan_unmonitor") else { return };
    let id = "SON-SCAN-5005";
    if suite.wants(id) {
        let on = config("sonarr")["autoUnmonitorPreviouslyDownloadedEpisodes"]
            .as_bool()
            .expect("autoUnmonitorPreviouslyDownloadedEpisodes");
        match run(async {
            let scan = Scan::new(MediaFacet::Series).await;
            let title = scan.add_title("Parity Series", Some("Parity Series"), true).await;
            let (episodes, paths) = scan.add_season_with_files(&title, "Parity Series", 2).await;
            let first = scan.scan_title(&title).await;
            let tracked = scan.tracked_files(&title).await;
            scan.remove_file(&paths[0]);
            scan.set_listed_files(&paths[1..]).await;
            let second = scan.scan_title(&title).await;
            (
                first.is_ok() && second.is_ok() && tracked == 2 && scan.tracked_files(&title).await == 1,
                scan.episode_monitored(&episodes[0]).await == Some(false),
            )
        }) {
            Ok((retired, unmonitored)) => suite.check(
                id,
                json!({"tracked_row_retired": true, "unmonitored": on}),
                json!({"tracked_row_retired": retired, "unmonitored": unmonitored}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    suite.finish();
}
