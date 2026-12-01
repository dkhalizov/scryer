//! Parity net, import area, extra files next to an import (P53, stream
//! `import_extras`): which sidecar files an import copies beside the video.
//!
//! Suites (all `scryer-application::parity_import::<fn>`) and ids:
//! - `son_import_extras`: SON-IMPORT-0021..0023 (ExtraService.ImportEpisode with
//!   importExtraFiles off) and the config entry SON-IMPORT-5006.
//! - `rad_import_extras`: RAD-IMPORT-0001..0005 (import_extras) and the config
//!   entry RAD-IMPORT-5005.
//!
//! Scryer code under test: `SceneSubtitlePlan::discover_for_import`
//! (import/workflow/sidecars.rs:97, through the parity-support seam
//! `parity_planned_sidecars`) on the in-memory app of the completed-download
//! fixture. The plan reads only the sidecars the download client reported
//! writing (native HTTP client) or subtitles inside Scryer's own archive
//! workspace; the rest of a download folder is never listed.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | release / download folder with video + extras on disk | the same files under a temp dir, `roots` = the folder, one video `(path, path)` |
//! | handlers consulted / `CanImportFile` calls 0, import off | no file planned: the download client reported no sidecars, so loose siblings (`.nfo`, `.sub`, `.ass`, `.srt`) are not read |
//! | RAD 0004 `subtitle_handler_files` (on, `.en.srt`) | the srt is reported by the client; planned files that are subtitles |
//! | RAD 0004 `other_handler_got_it` false / RAD 0005 `subtitle_handler_got_it` false | no planned file is a non-subtitle / a subtitle |
//! | RAD 0005 `other_handler_files` (on, `.nfo`) | the nfo is reported by the client; planned files that are not subtitles. Scryer has no "other" handler (a reported non-subtitle is skipped); waived D75(2), our captured config has extras off and lists only srt (P58) |
//! | config `importExtraFiles` false / true (captured mediamanagement.json) | a `.srt` beside the video, reported by nobody: expected planned `[]` when off, `[the srt]` when on; actual what the plan returns |
//!
//! Self-check: a `.srt` the client reported IS planned (RAD 0004 and the
//! `reported_subtitle_is_planned` assertion), so the empty plans of the off
//! cases are not a constant.
//!
//! Ignored keys: `extra_file_extensions`, `extra_services`, `is_read_only`,
//! `series_path`, `episode_file`, `job_folder`, `note`. No extension-list
//! setting exists in Scryer.
//!
//! Unmapped (tests: []), with reasons:
//! - RAD-IMPORT-0006, 0007 (release folder listed recursively when it is a job
//!   folder, top level otherwise): Scryer lists no download folder (sidecars
//!   are client-reported only), so there is no listing mode to compare.

use std::path::{Path, PathBuf};

use scryer_application::parity_support::{completed_download as fixture, parity_planned_sidecars};
use scryer_domain::MediaFacet;
use scryer_parity::Suite;
use serde_json::{Value, json};

use super::rebase;

fn file_name(path: &str) -> String {
    Path::new(path.replace('\\', "/").as_str())
        .file_name()
        .expect("file name")
        .to_string_lossy()
        .into_owned()
}

fn is_subtitle(name: &str) -> bool {
    matches!(
        Path::new(name).extension().and_then(|e| e.to_str()),
        Some("srt" | "ass" | "ssa" | "sub" | "vtt")
    )
}

/// Writes `files` under `dir` (rebased) and returns the planned sidecar file
/// names for the first video among them, with `reported` (file names) given as
/// the client's sidecars.
fn planned(dir: &Path, facet: MediaFacet, files: &[String], reported: &[String]) -> Vec<String> {
    let paths: Vec<PathBuf> = files.iter().map(|f| rebase(dir, f)).collect();
    for path in &paths {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, b"1\n00:00:01,000 --> 00:00:02,000\nhi\n").expect("write");
    }
    let video = paths
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "mkv"))
        .expect("a video")
        .clone();
    let root = video.parent().expect("folder").to_path_buf();
    let client_sidecars: Vec<PathBuf> = paths
        .iter()
        .filter(|p| reported.contains(&p.file_name().unwrap().to_string_lossy().into_owned()))
        .cloned()
        .collect();
    let app = fixture::app(vec![], vec![], vec![], vec![], vec![]);
    let title = fixture::title("title-1", "Title", facet);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mut names: Vec<String> = rt
        .block_on(parity_planned_sidecars(
            &app,
            &title,
            &[(video.clone(), video)],
            &[root],
            &client_sidecars,
        ))
        .expect("plan")
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("array")
        .iter()
        .map(|s| s.as_str().expect("string").to_string())
        .collect()
}

fn reported_subtitle_is_planned(dir: &Path) {
    let got = planned(
        &dir.join("self-check"),
        MediaFacet::Movie,
        &["/C/Release/Movie.2022.mkv".into(), "/C/Release/Movie.2022.en.srt".into()],
        &["Movie.2022.en.srt".into()],
    );
    assert_eq!(got, vec!["Movie.2022.en.srt".to_string()], "a reported subtitle is planned");
}

fn corpus_cases(file: &str, ids: &[&str]) -> Vec<Value> {
    let all: Vec<Value> = scryer_parity::corpus(file);
    all.into_iter()
        .filter(|c| ids.contains(&c["id"].as_str().expect("id")))
        .collect()
}

/// importExtraFiles from the captured mediamanagement.json: expected planned
/// files for a `.srt` beside the video that the client did not report.
fn config_outcome(app: &str, dir: &Path, facet: MediaFacet) -> (Value, Value) {
    let config: Value =
        scryer_parity::corpus(&format!("corpus/captured/{app}/config/mediamanagement.json"));
    let on = config["importExtraFiles"].as_bool().expect("importExtraFiles");
    let expected = if on { vec!["Title.en.srt".to_string()] } else { vec![] };
    let got = planned(
        dir,
        facet,
        &["/C/Release/Title.mkv".into(), "/C/Release/Title.en.srt".into()],
        &[],
    );
    (json!({"imported": expected}), json!({"imported": got}))
}

#[test]
fn son_import_extras() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::son_import_extras")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    reported_subtitle_is_planned(tmp.path());
    let file = "corpus/reference/sonarr/import/Extras.ExtraServiceFixture.json";
    for case in corpus_cases(file, &["SON-IMPORT-0021", "SON-IMPORT-0022", "SON-IMPORT-0023"]) {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let g = &case["input"]["given"];
        assert_eq!(g["config"]["import_extra_files"], false, "{id}");
        let got = planned(&tmp.path().join(id), MediaFacet::Series, &strings(&g["files_in_download_folder"]), &[]);
        suite.check(id, json!({"imported": []}), json!({"imported": got}));
    }
    let id = "SON-IMPORT-5006";
    if suite.wants(id) {
        let (expected, actual) = config_outcome("sonarr", &tmp.path().join(id), MediaFacet::Series);
        suite.check(id, expected, actual);
    }
    suite.finish();
}

#[test]
fn rad_import_extras() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::rad_import_extras")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    reported_subtitle_is_planned(tmp.path());
    let ids = ["RAD-IMPORT-0001", "RAD-IMPORT-0002", "RAD-IMPORT-0003", "RAD-IMPORT-0004", "RAD-IMPORT-0005"];
    for case in corpus_cases("corpus/reference/radarr/import/extras.json", &ids) {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let g = &case["input"]["given"];
        let files = strings(&g["release_files"]);
        let dir = tmp.path().join(id);
        if g["import_extra_files"] == false {
            let got = planned(&dir, MediaFacet::Movie, &files, &[]);
            suite.check(id, json!({"imported": []}), json!({"imported": got}));
            continue;
        }
        // Extras on: the client reports every file next to the video.
        let reported: Vec<String> = files.iter().map(|f| file_name(f)).filter(|n| !n.ends_with(".mkv")).collect();
        let got = planned(&dir, MediaFacet::Movie, &files, &reported);
        let subtitles: Vec<&String> = got.iter().filter(|n| is_subtitle(n)).collect();
        let others: Vec<&String> = got.iter().filter(|n| !is_subtitle(n)).collect();
        let (expected, actual) = if case["expect"].get("subtitle_handler_files").is_some() {
            let names: Vec<String> = strings(&case["expect"]["subtitle_handler_files"]).iter().map(|f| file_name(f)).collect();
            (
                json!({"subtitle_handler_files": names, "other_handler_got_it": case["expect"]["other_handler_got_it"]}),
                json!({"subtitle_handler_files": subtitles, "other_handler_got_it": !others.is_empty()}),
            )
        } else {
            let names: Vec<String> = strings(&case["expect"]["other_handler_files"]).iter().map(|f| file_name(f)).collect();
            (
                json!({"other_handler_files": names, "subtitle_handler_got_it": case["expect"]["subtitle_handler_got_it"]}),
                json!({"other_handler_files": others, "subtitle_handler_got_it": !subtitles.is_empty()}),
            )
        };
        suite.check(id, expected, actual);
    }
    let id = "RAD-IMPORT-5005";
    if suite.wants(id) {
        let (expected, actual) = config_outcome("radarr", &tmp.path().join(id), MediaFacet::Movie);
        suite.check(id, expected, actual);
    }
    suite.finish();
}
