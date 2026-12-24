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
//! - `son_scan_after_refresh`: SON-SCAN-5003, `rad_scan_after_refresh`:
//!   RAD-SCAN-5001 (`rescanAfterRefresh`), driven through the scheduled library
//!   refresh (`AppUseCase::background_library_refresh_with_tracking`).
//! - `son_scan_media_info_refresh` (P54, group maintenance-25): SON-SCAN-0030,
//!   0031, 0034..0039 (UpdateMediaInfoServiceFixture.json), driven through
//!   `AppUseCase::refresh_stale_media_analysis` (`media/refresh.rs`) with a
//!   scripted media analyzer (`parity_support::media_refresh`).
//! - `rad_scan_media_info_refresh` (P115): RAD-IMPORT-0067, 0068, the Radarr
//!   twins (corpus/reference/radarr/import/media_info.json), on the same seam.
//!
//! Translation, reference -> Scryer:
//!
//! | Reference | Scryer |
//! |---|---|
//! | the files of a series whose media info is stale | media-file rows below the current analysis revision, each with an old media info (1920 px, 7200 s) |
//! | `GetMediaInfo(path)` count n | the analyzer was asked to read that file n times (the name's last path part picks the file; a name no file has counts every read) |
//! | the reader returns media info / returns null / the file cannot be read | the analyzer returns a video / `NoVideo` / an error |
//! | `MediaFileService.Update(..)` count n | n files had their stored media info replaced by a read (the refresh failure marker Scryer records for a file it could not read is not an update: it keeps the old media info) |
//! | `file_media_info_is_null` false | the file still has its old media info |
//! | file does not exist on disk | the row's path is not a file |
//! | (guard, no reference counterpart) | every case also compares `pass_reached_the_files`: the pass read the file under test, or for 0030 a readable control file next to the missing ones was read and saved, so a pass that bailed out cannot read as "nothing read, nothing saved" |
//!
//! | Radarr `probed`, `updated`, `probed_ok` | reads, files saved by a read, and their names. The two files of 0067 have one name in the reference and two here (the script goes by name) |
//! | `CreateFolder(series.Path)` count n (0004) | a directory for the series exists after the scan: `n > 0` |
//! | `createEmpty{Series,Movie}Folders` | a title that is added, then scanned, has a directory in the library root: equals the setting. 0004: the series' stored folder does not exist (a sibling folder does), the scan runs, and the series folder is created or not |
//! | `rescanAfterRefresh` | an untracked file in the folder of a title with fresh metadata is tracked after the scheduled refresh: equals `always` |
//! | `deleteEmptyFolders` | an existing empty movie folder is gone after the title scan: equals the setting |
//! | `autoUnmonitorPreviouslyDownloaded{Movies,Episodes}` | the movie (episode) whose tracked file was deleted from disk is unmonitored by the next title scan: equals the setting. The scenario also requires the tracked row to be retired, so a scan that did nothing cannot pass for "left monitored" |
//!
//! The "deleted for a reason other than upgrade" half of RAD-SCAN-5003 (an
//! upgrade replacement must not unmonitor) is not staged: an upgrade goes
//! through import, not the scan.
//!
//! SON-SCAN-5005 (P58): an episode whose file vanished at rescan is
//! unmonitored at the end of the scan (title_scan.rs
//! `unmonitor_episodes_left_without_file`); the renamed-file exception is
//! pinned by a unit test in `lib_tests/parity_scan.rs`.

use scryer_application::parity_support::media_refresh::{Read, Refresh};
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

#[test]
fn son_scan_after_refresh() {
    scan_after_refresh("son_scan_after_refresh", "SON-SCAN-5003", "sonarr", async {
        let scan = Scan::new(MediaFacet::Series).await;
        let title = scan
            .add_title("Parity Series", Some("Parity Series"), true)
            .await;
        scan.add_season_with_files(&title, "Parity Series", 1).await;
        scan.mark_hydrated(&title).await;
        let before = scan.tracked_files(&title).await;
        let refreshed = scan.background_refresh().await;
        (refreshed, before, scan.tracked_files(&title).await)
    });
}

#[test]
fn rad_scan_after_refresh() {
    scan_after_refresh("rad_scan_after_refresh", "RAD-SCAN-5001", "radarr", async {
        let scan = Scan::new(MediaFacet::Movie).await;
        let title = scan
            .add_title("Parity Movie", Some("Parity Movie (2026)"), true)
            .await;
        scan.drop_file("Parity Movie (2026)", "Parity Movie (2026) - 1080p.mkv")
            .await;
        scan.mark_hydrated(&title).await;
        let before = scan.tracked_files(&title).await;
        let refreshed = scan.background_refresh().await;
        (refreshed, before, scan.tracked_files(&title).await)
    });
}

/// `scenario`: the refresh result, then the tracked files before and after it.
fn scan_after_refresh(
    name: &str,
    id: &str,
    app: &str,
    scenario: impl std::future::Future<Output = (Result<(), String>, usize, usize)>,
) {
    let Some(mut suite) = Suite::open(&format!("scryer-application::parity_scan::{name}")) else {
        return;
    };
    if suite.wants(id) {
        let always = config(app)["rescanAfterRefresh"]
            .as_str()
            .expect("rescanAfterRefresh")
            == "always";
        match run(scenario) {
            Ok((refreshed, before, after)) => suite.check(
                id,
                json!({"refresh": null, "tracked_before": 0, "new_file_tracked": always}),
                json!({"refresh": refreshed.err(), "tracked_before": before, "new_file_tracked": after == 1}),
            ),
            Err(e) => suite.record(id, false, format!("SEAM: {e}")),
        }
    }
    suite.finish();
}

const CONTROL: &str = "control.mkv";

/// SON-SCAN-0030, 0031, 0034..0039: the read-then-save-or-keep branches of the
/// stale media-info refresh.
#[test]
fn son_scan_media_info_refresh() {
    let Some(mut suite) = Suite::open("scryer-application::parity_scan::son_scan_media_info_refresh") else { return };
    let cases: Vec<Value> = corpus("corpus/reference/sonarr/scan/MediaFiles.MediaInfo.UpdateMediaInfoServiceFixture.json");
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let base = |path: &str| path.rsplit('/').next().unwrap().to_string();
        // (file name, read, exists) per scenario; the corpus `reader` is prose.
        let files: Vec<(String, Read, bool)> = match id {
            // `control.mkv` is on disk and readable: it proves the pass ran
            "SON-SCAN-0030" => vec![
                ("file-1.mkv".into(), Read::Video, false),
                ("file-2.mkv".into(), Read::Video, false),
                (CONTROL.into(), Read::Video, true),
            ],
            "SON-SCAN-0031" => vec![("media2.mkv".into(), Read::NoVideo, true), ("media.mkv".into(), Read::Video, true)],
            "SON-SCAN-0034" => vec![("media.mkv".into(), Read::Video, true)],
            "SON-SCAN-0035" | "SON-SCAN-0036" => vec![("media.mkv".into(), Read::NoVideo, true)],
            "SON-SCAN-0037" | "SON-SCAN-0038" | "SON-SCAN-0039" => {
                vec![(base(given["file"]["path"].as_str().unwrap()), Read::NoVideo, true)]
            }
            other => panic!("unmapped media info case {other}"),
        };
        let spec: Vec<(&str, Read, bool)> = files.iter().map(|(n, r, e)| (n.as_str(), *r, *e)).collect();
        let outcome = run(async {
            let refresh = Refresh::new(&spec).await;
            refresh.run().await;
            (refresh.reads(), refresh.saved().await, refresh.kept_old_media_info(&files[0].0).await)
        });
        let (reads, saved, kept_old) = match outcome {
            Ok(v) => v,
            Err(e) => {
                suite.record(id, false, format!("SEAM: {e}"));
                continue;
            }
        };
        // the pass reached the files: the control file (0030) or the file under test was read
        let reached = if files.iter().any(|(n, _, _)| n == CONTROL) {
            reads.iter().any(|r| r == CONTROL) && saved.iter().any(|r| r == CONTROL)
        } else {
            !reads.is_empty()
        };
        let reads: Vec<String> = reads.into_iter().filter(|r| r != CONTROL).collect();
        let saved: Vec<String> = saved.into_iter().filter(|r| r != CONTROL).collect();
        let expect = &case["expect"];
        if let Some(calls) = expect["calls"].as_object() {
            let mut expected = std::collections::BTreeMap::new();
            let mut actual = std::collections::BTreeMap::new();
            expected.insert("pass_reached_the_files".to_string(), 1u64);
            actual.insert("pass_reached_the_files".to_string(), u64::from(reached));
            for (key, n) in calls {
                expected.insert(key.clone(), n.as_u64().unwrap());
                let count = if let Some(path) = key.strip_prefix("GetMediaInfo(").and_then(|k| k.strip_suffix(')')) {
                    let name = base(path);
                    if files.iter().any(|(n, _, _)| *n == name) {
                        reads.iter().filter(|r| **r == name).count()
                    } else {
                        reads.len()
                    }
                } else {
                    saved.len()
                };
                actual.insert(key.clone(), count as u64);
            }
            suite.check(id, expected, actual);
        } else {
            suite.check(
                id,
                json!({"pass_reached_the_files": true, "file_media_info_is_null": expect["file_media_info_is_null"]}),
                json!({"pass_reached_the_files": reached, "file_media_info_is_null": !kept_old}),
            );
        }
    }
    suite.finish();
}

/// RAD-IMPORT-0067, 0068: files that are gone, and a read that fails.
#[test]
fn rad_scan_media_info_refresh() {
    let Some(mut suite) = Suite::open("scryer-application::parity_scan::rad_scan_media_info_refresh") else { return };
    let cases: Vec<Value> = corpus("corpus/reference/radarr/import/media_info.json");
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !["RAD-IMPORT-0067", "RAD-IMPORT-0068"].contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let on_disk = given["files_exist"].as_bool().expect("files_exist");
        let fails = |name: &Value| given["probe_fails_for"].as_array().is_some_and(|names| names.contains(name));
        let mut files: Vec<(String, Read, bool)> = given["files"]
            .as_array()
            .expect("files")
            .iter()
            .enumerate()
            .map(|(n, file)| {
                let name = file["relative_path"].as_str().expect("relative_path");
                let read = if fails(&file["relative_path"]) { Read::Fails } else { Read::Video };
                (if on_disk { name.to_string() } else { format!("{n}-{name}") }, read, on_disk)
            })
            .collect();
        // On disk and readable: it proves the pass ran.
        files.push((CONTROL.into(), Read::Video, true));
        let spec: Vec<(&str, Read, bool)> = files.iter().map(|(n, r, e)| (n.as_str(), *r, *e)).collect();
        let outcome = run(async {
            let refresh = Refresh::new(&spec).await;
            refresh.run().await;
            (refresh.reads(), refresh.saved().await)
        });
        let (reads, saved) = match outcome {
            Ok(v) => v,
            Err(e) => {
                suite.record(id, false, format!("SEAM: {e}"));
                continue;
            }
        };
        assert!(saved.iter().any(|name| name == CONTROL), "{id}: the pass did not run");
        for (name, read, _) in &files {
            assert!(*read != Read::Fails || reads.contains(name), "{id}: {name} was not read");
        }
        let without_control =
            |names: Vec<String>| names.into_iter().filter(|name| name != CONTROL).collect::<Vec<_>>();
        let (reads, saved) = (without_control(reads), without_control(saved));
        let actual = json!({"probed": reads.len(), "probed_ok": saved, "updated": saved.len()});
        let seen: serde_json::Map<String, Value> = case["expect"]
            .as_object()
            .expect("expect")
            .keys()
            .map(|key| (key.clone(), actual[key].clone()))
            .collect();
        suite.check(id, case["expect"].clone(), Value::Object(seen));
    }
    suite.finish();
}
