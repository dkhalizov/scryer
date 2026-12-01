//! Parity net, torrent area, import verification (stream torrent_verify).
//!
//! Suites (prefix `scryer-application::parity_torrent::`):
//! - `son_tracked_imported`: Sonarr TrackedDownloadAlreadyImportedFixture,
//!   SON-TORRENT-0103..0108 (op `tracked_download.is_imported`; the id set is
//!   asserted).
//! - `rad_import_verify`: Radarr CompletedDownloadService.ImportFixture,
//!   RAD-TORRENT-0001..0005 (op `completed_download.import`; id set asserted).
//!
//! Scryer code under test: `completed_download_handler::verify_import`
//! (import/completed_download/verification.rs:50, pub) over the import-artifact
//! rows of one download, on the fixture app of
//! `scryer_application::parity_support::completed_download`
//! (`app_with_artifacts`: in-memory titles, episodes and artifact rows). It
//! reaches the rule in `verify_import_outcome_with_mode` (verification.rs:215):
//! the download is verified (success) when its recorded imports prove it, and
//! stays unverified (ImportBlocked in the poll loop) otherwise.
//!
//! Translation, Sonarr (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | tracked download of `episode_ids` | a series title with season 1 and one episode per id; the release name `Show.S01E01...` (`S01E01E02` for two ids), which is what Scryer derives the expected episodes from |
//! | history `DownloadFolderImported` for episode n | one artifact row `imported` for episode n of the download (client-1 / nzbget / dl-1) |
//! | history `Grabbed` | no row: a grab is the submission record, not an import artifact. 0103 (no history), 0104 and 0105 (only Grabbed) therefore all become "no rows" |
//! | `expect.imported` | `verify_import(...)` success |
//!
//! Self-check against a vacuous false: every `imported: false` case is run
//! again with an `imported` row for every episode, which must verify, so a false
//! comes from the missing episodes and not from a broken fixture.
//!
//! Translation, Radarr:
//!
//! | Reference | Scryer |
//! |---|---|
//! | `import_results[].result` Imported / Rejected / Skipped | artifact result `imported` / `rejected` / `skipped` (a held approved file), one row per result, file name from `path` |
//! | `expect.state` Imported / ImportBlocked | `verify_import` success / not |
//! | `expect.download_completed_events` 1 / 0 | 1 when verification succeeds (Scryer completes the import only then), else 0 |
//!
//! Ignored keys: `expect.process_path` (RAD-0004, 0005: the mock call that the
//! reference's import service receives; Scryer's import hands the folder to its
//! own importer in `import`, which this verification-only suite does not run),
//! `download_item`, `client`, `movie_by_title`, `movie_by_id`,
//! `most_recent_history`, `history_by_download_id_count` (the reference's
//! lookups; Scryer's tracked download already carries its title from the
//! submission). The tracked download is a movie of `title-1`.
//!
//! Twin check as above for the blocked cases (an extra `imported` row verifies).
//!
//! Unmapped (tests: []): none of the 11 ids of these two fixtures.

use scryer_application::completed_download_handler::verify_import;
use scryer_application::parity_support::completed_download as fixture;
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// `verify_import` for a series download of `episode_ids` (1-based numbers)
/// holding `rows` as `(episode number, result)`.
fn verify_series(episode_numbers: &[u64], rows: &[(u64, &str)]) -> bool {
    let titles = vec![fixture::title("title-1", "Show", MediaFacet::Series)];
    let collections = vec![fixture::collection("season-1", "title-1", "1")];
    let episodes = episode_numbers
        .iter()
        .map(|n| fixture::episode(&format!("ep-{n}"), "title-1", "season-1", "1", &n.to_string()))
        .collect();
    let artifacts = rows
        .iter()
        .map(|(n, result)| {
            fixture::artifact(Some(&format!("ep-{n}")), &format!("Show.S01E{n:02}.mkv"), result)
        })
        .collect::<Vec<_>>();
    let imported = artifacts.iter().filter(|a| a.result == "imported").count();
    let app = fixture::app_with_artifacts(titles, collections, episodes, artifacts);
    let release = if episode_numbers.len() > 1 {
        "Show.S01E01E02.1080p.WEB-DL"
    } else {
        "Show.S01E01.1080p.WEB-DL"
    };
    let td = fixture::tracked_download("title-1", "series", release);
    rt().block_on(verify_import(&app, &td, imported))
        .expect("verification")
}

#[test]
fn son_tracked_imported() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::son_tracked_imported") else {
        return;
    };
    let cases: Vec<Value> =
        corpus("corpus/reference/sonarr/torrent/TrackedDownloadAlreadyImportedFixture.json");
    let ids: Vec<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "SON-TORRENT-0103",
            "SON-TORRENT-0104",
            "SON-TORRENT-0105",
            "SON-TORRENT-0106",
            "SON-TORRENT-0107",
            "SON-TORRENT-0108"
        ]
    );
    for c in &cases {
        let id = c["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        assert_eq!(c["input"]["op"], "tracked_download.is_imported");
        let numbers: Vec<u64> = c["input"]["given"]["episode_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_u64().unwrap())
            .collect();
        let rows: Vec<(u64, &str)> = c["input"]["given"]["history"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["event_type"] == "DownloadFolderImported")
            .map(|h| (h["episode_id"].as_u64().unwrap(), "imported"))
            .collect();
        let actual = verify_series(&numbers, &rows);
        let expected = c["expect"]["imported"].as_bool().unwrap();
        if !expected {
            let all: Vec<(u64, &str)> = numbers.iter().map(|n| (*n, "imported")).collect();
            assert!(
                verify_series(&numbers, &all),
                "{id}: fixture self-check: every episode imported must verify"
            );
        }
        suite.check(id, json!({"imported": expected}), json!({"imported": actual}));
    }
    suite.finish();
}

/// `verify_import` for a movie download holding one row per `(file, result)`.
fn verify_movie(rows: &[(String, String)]) -> bool {
    let titles = vec![fixture::title("title-1", "Droned", MediaFacet::Movie)];
    let artifacts = rows
        .iter()
        .map(|(file, result)| fixture::artifact(Some("movie-file"), file, result))
        .collect::<Vec<_>>();
    let imported = artifacts.iter().filter(|a| a.result == "imported").count();
    let app = fixture::app_with_artifacts(titles, vec![], vec![], artifacts);
    let td = fixture::tracked_download("title-1", "movie", "Drone.1998");
    rt().block_on(verify_import(&app, &td, imported))
        .expect("verification")
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap().to_string()
}

#[test]
fn rad_import_verify() {
    let Some(mut suite) = Suite::open("scryer-application::parity_torrent::rad_import_verify") else {
        return;
    };
    let cases: Vec<Value> = corpus("corpus/reference/radarr/torrent/CompletedDownloadService.ImportFixture.json");
    let ids: Vec<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["RAD-TORRENT-0001", "RAD-TORRENT-0002", "RAD-TORRENT-0003", "RAD-TORRENT-0004", "RAD-TORRENT-0005"]
    );
    for c in &cases {
        let id = c["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        assert_eq!(c["input"]["op"], "completed_download.import");
        let rows: Vec<(String, String)> = c["input"]["given"]["import_results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let result = match r["result"].as_str().unwrap() {
                    "Imported" => "imported",
                    "Rejected" => "rejected",
                    "Skipped" => "skipped",
                    other => panic!("{id}: unmapped import result {other}"),
                };
                (file_name(r["path"].as_str().unwrap()), result.to_string())
            })
            .collect();
        let verified = verify_movie(&rows);
        // `process_path` is dropped from both sides (header: not reproduced).
        let mut expect = c["expect"].as_object().unwrap().clone();
        expect.remove("process_path");
        let mut actual = serde_json::Map::new();
        for k in expect.keys() {
            let a = match k.as_str() {
                "state" => json!(if verified { "Imported" } else { "ImportBlocked" }),
                "download_completed_events" => json!(u32::from(verified)),
                other => panic!("{id}: unmapped expect key {other}"),
            };
            actual.insert(k.clone(), a);
        }
        if !verified {
            let mut twin = rows.clone();
            twin.push(("Droned.1998.extra.mkv".to_string(), "imported".to_string()));
            assert!(verify_movie(&twin), "{id}: fixture self-check: an imported row must verify");
        }
        suite.check(id, Value::Object(expect), Value::Object(actual));
    }
    suite.finish();
}
