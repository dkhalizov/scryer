//! Parity net, import area, stream `import_known_files` (P115): which files of
//! a title's folder a scan takes as new.
//!
//! Suites (prefix `scryer-application::parity_import::`):
//! - `son_scan_known_files`: Sonarr MediaFileService.FilterExistingFiles
//!   (SON-IMPORT-0243..0245, 0247, 0248) and the two ImportApprovedEpisodes
//!   cases of a file that is already in the series folder (0136, 0148).
//! - `rad_scan_known_files`: the Radarr twins (RAD-IMPORT-0053..0055, 0057,
//!   0058) and RAD-IMPORT-0182.
//!
//! Scryer code under test: `AppUseCase::scan_title_library` (library/scan/
//! title_scan.rs, title_finalize.rs) on the scan fixture of
//! `parity_support::scan`: real files in a temporary library root, listed by a
//! scanner double, and in-memory stores.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | `files` | files in the title's folder that the scanner lists. A movie uses the reference's names. A series file has to name an episode to get a record, so `fileN` becomes `Parity Title - 1x0N - Episode ..` and `FILEN` the same name with `EPISODE` |
//! | `existing_relative_paths`, `known_relative_paths` | media file records of the title at those paths |
//! | the filter's result | the paths of the records the scan added, under their reference names |
//! | `UpgradeEpisodeFile` 0, `file_placed_times` 0 | files the scan moved: the file is not at its path any more, or its record names another path |
//! | `Delete(ManualOverride)` 1 with one record at the same path | the old record is replaced, so the path has one record after the scan. Scryer updates the record in place; the delete reason has no counterpart |
//!
//! SON-IMPORT-0247 and RAD-IMPORT-0057 leave the record of `file2` out of the
//! count: whether it is retired depends on the file system.
// fork (P115)

use std::path::PathBuf;

use scryer_application::parity_support::scan::Scan;
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

const FOLDER: &str = "Parity Title";

/// The name on disk of the reference's `/C/file1.avi` or `file1.avi`.
fn on_disk(facet: &MediaFacet, reference: &str) -> String {
    let name = reference.rsplit('/').next().expect("file name");
    if *facet == MediaFacet::Movie {
        return name.to_string();
    }
    let number = name.trim_end_matches(".avi").chars().last().expect("file number");
    let word = if name.starts_with("FILE") { "EPISODE" } else { "Episode" };
    format!("{FOLDER} - 1x0{number} - {word} WEBDL-1080p.mkv")
}

/// A title whose folder holds `files`, with a record for each of `known`.
async fn title_with_files(facet: &MediaFacet, files: &[&str], known: &[&str]) -> (Scan, String) {
    let scan = Scan::new(facet.clone()).await;
    let title = scan.add_title(FOLDER, Some(FOLDER), true).await;
    if *facet != MediaFacet::Movie {
        // For its episodes; the files it lists are replaced below.
        scan.add_season_with_files(&title, FOLDER, 3).await;
    }
    let paths: Vec<PathBuf> =
        files.iter().map(|file| scan.path(FOLDER, &on_disk(facet, file))).collect();
    for path in &paths {
        std::fs::write(path, b"video").expect("write file");
    }
    scan.set_listed_files(&paths).await;
    for file in known {
        scan.add_movie_file(&title, FOLDER, &on_disk(facet, file)).await;
    }
    (scan, title)
}

/// The files a scan adds records for, as the reference names them.
async fn new_files(facet: &MediaFacet, files: &[&str], known: &[&str]) -> Vec<String> {
    let (scan, title) = title_with_files(facet, files, known).await;
    let before = scan.tracked_paths(&title).await;
    assert_eq!(before.len(), known.len(), "records before the scan: {before:?}");
    scan.scan_title(&title).await.expect("scan");
    let after = scan.tracked_paths(&title).await;
    for path in &before {
        assert!(after.iter().filter(|p| *p == path).count() <= 1, "two records for {path:?}");
    }
    let mut added: Vec<String> = after
        .iter()
        .filter(|path| !before.contains(path))
        .map(|path| {
            files
                .iter()
                .find(|file| scan.path(FOLDER, &on_disk(facet, file)) == **path)
                .map_or_else(|| format!("unexpected {path:?}"), |file| (*file).to_string())
        })
        .collect();
    added.sort();
    added
}

/// `(files moved by the scan, records of the file)` for one file that is
/// already in the title's folder.
async fn file_in_place(facet: &MediaFacet, recorded: bool) -> (usize, usize) {
    let files = ["file1.avi"];
    let (scan, title) = title_with_files(facet, &files, if recorded { &files } else { &[] }).await;
    let path = scan.path(FOLDER, &on_disk(facet, files[0]));
    scan.scan_title(&title).await.expect("scan");
    let records = scan.tracked_paths(&title).await;
    let moved = !path.exists() || records.iter().any(|record| *record != path);
    (usize::from(moved), records.len())
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().map(|list| list.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// The reference's checks on the filtered list, and the same checks on `added`.
fn compare(expect: &Value, added: &[String]) -> (Value, Value) {
    let present = |value: &Value| -> Vec<String> {
        strings(value).into_iter().filter(|name| added.iter().any(|a| a == name)).map(String::from).collect()
    };
    let (mut expected, mut actual) = (serde_json::Map::new(), serde_json::Map::new());
    for (key, value) in expect.as_object().expect("expect") {
        let (want, have) = match key.as_str() {
            "result" | "result_set" | "result_equivalent_to" => {
                let mut want = strings(value);
                want.sort_unstable();
                (json!(want), json!(added))
            }
            "count" => (value.clone(), json!(added.len())),
            "contains" => (value.clone(), json!(present(value))),
            "excludes" => (json!([]), json!(present(value))),
            other => panic!("unmapped expect key {other}"),
        };
        expected.insert(key.clone(), want);
        actual.insert(key.clone(), have);
    }
    (Value::Object(expected), Value::Object(actual))
}

async fn filter_cases(suite: &mut Suite, facet: MediaFacet, file: &str, op: &str, known_key: &str, ids: &[&str]) {
    let cases: Vec<Value> = corpus(file);
    for case in cases.iter().filter(|case| case["input"]["op"] == op) {
        let id = case["id"].as_str().expect("case id");
        if !ids.contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let added = new_files(&facet, &strings(&given["files"]), &strings(&given[known_key])).await;
        let (expected, actual) = compare(&case["expect"], &added);
        suite.check(id, expected, actual);
    }
}

fn case(file: &str, id: &str) -> Option<Value> {
    let cases: Vec<Value> = corpus(file);
    cases.into_iter().find(|case| case["id"] == id)
}

#[tokio::test]
async fn son_scan_known_files() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::son_scan_known_files") else { return };
    filter_cases(
        &mut suite,
        MediaFacet::Series,
        "corpus/reference/sonarr/import/MediaFiles.MediaFileServiceTests.FilterFixture.json",
        "MediaFileService.FilterExistingFiles",
        "existing_relative_paths",
        &["SON-IMPORT-0243", "SON-IMPORT-0244", "SON-IMPORT-0245", "SON-IMPORT-0247", "SON-IMPORT-0248"],
    )
    .await;
    let approved =
        "corpus/reference/sonarr/import/MediaFiles.EpisodeImport.ImportApprovedEpisodesFixture.json";
    if let Some(case) = case(approved, "SON-IMPORT-0136").filter(|_| suite.wants("SON-IMPORT-0136")) {
        let (moved, records) = file_in_place(&MediaFacet::Series, false).await;
        assert_eq!(records, 1, "the scan records the file");
        suite.check(
            "SON-IMPORT-0136",
            case["expect"]["calls"]["UpgradeEpisodeFile(copyOnly: false)"].as_u64(),
            Some(moved as u64),
        );
    }
    if let Some(case) = case(approved, "SON-IMPORT-0148").filter(|_| suite.wants("SON-IMPORT-0148")) {
        let (_, records) = file_in_place(&MediaFacet::Series, true).await;
        suite.check(
            "SON-IMPORT-0148",
            case["input"]["given"]["existing_files_with_same_relative_path"].as_u64(),
            Some(records as u64),
        );
    }
    suite.finish();
}

#[tokio::test]
async fn rad_scan_known_files() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::rad_scan_known_files") else { return };
    filter_cases(
        &mut suite,
        MediaFacet::Movie,
        "corpus/reference/radarr/import/media_file_service.json",
        "filter_existing_files",
        "known_relative_paths",
        &["RAD-IMPORT-0053", "RAD-IMPORT-0054", "RAD-IMPORT-0055", "RAD-IMPORT-0057", "RAD-IMPORT-0058"],
    )
    .await;
    let approved = "corpus/reference/radarr/import/import_approved.json";
    if let Some(case) = case(approved, "RAD-IMPORT-0182").filter(|_| suite.wants("RAD-IMPORT-0182")) {
        let (moved, records) = file_in_place(&MediaFacet::Movie, false).await;
        assert_eq!(records, 1, "the scan records the file");
        suite.check("RAD-IMPORT-0182", case["expect"]["file_placed_times"].as_u64(), Some(moved as u64));
    }
    suite.finish();
}
