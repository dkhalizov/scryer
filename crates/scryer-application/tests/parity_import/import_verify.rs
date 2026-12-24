//! Parity net, import area, stream `import_verify` (P115): when a completed
//! series download counts as imported.
//!
//! Suite `scryer-application::parity_import::son_import_verify`: Sonarr
//! CompletedDownloadService.ImportFixture, SON-IMPORT-0001..0010.
//!
//! Scryer code under test: `completed_download_handler::verify_import`
//! (import/completed_download/verification.rs) over the import-artifact rows of
//! one download, as `rad_import_verify` does for the Radarr twin of this
//! fixture (tests/parity_torrent/torrent_verify.rs).
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | `remote_episode.episodes` | the release name of the grab numbers that many episodes (`S01E01E02E03`, no number at all for an empty list); Scryer derives the expected episodes from it. Ids 0 stand for episodes 1.. in order |
//! | `most_recent_history_for_download_id.source_title` | the release name of the grab |
//! | `process_path_results[]` approved without errors / approved with errors / not approved | artifact rows `imported` / `skipped` / `rejected`, one per episode of the result (episode 1 when it lists none: every such path is S01E01) |
//! | `tracked_download_already_imported` | an earlier pass's `imported` row for every expected episode that has an id. In SON-IMPORT-0005 the episodes have no id (0), so its history names none of them |
//! | `state` Imported / ImportBlocked | compared as `imported`: `verify_import` success / not. The kind of "not imported" is not compared: after a partial pass (0004, 0005) Scryer's download is not blocked but stays import pending with a warning and is retried (result_state.rs `schedule_partial_import_retry`) |
//! | `events.DownloadCompletedEvent` 1 / 0 | 1 when the verification succeeds (the import completes only then), else 0 |
//!
//! No download folder exists here, so the rows alone decide. With a folder that
//! holds only the one imported video, Scryer accepts a pack that delivered less
//! than its name says, where Sonarr blocks it (pinned by
//! completed_download/tests/verification.rs).
//!
//! Twin check: every blocked case with numbered episodes verifies once each of
//! them has an `imported` row.
//!
//! Ignored keys: `calls` (the mock call of the import service), `item`,
//! `download_client`, `series_lookup`, `series_by_id`, `episodes_by_ids` (the
//! tracked download already carries its title).
// fork (P115)

use scryer_application::completed_download_handler::verify_import;
use scryer_application::parity_support::completed_download as fixture;
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

/// `(episode number, file name, artifact result)`.
type Row = (u64, String, &'static str);

fn verified(release: &str, episodes: u64, rows: &[Row]) -> bool {
    let id = |n: u64| format!("ep-{n}");
    let artifacts: Vec<_> = rows
        .iter()
        .map(|(n, file, result)| fixture::artifact(Some(&id(*n)), file, result))
        .collect();
    let imported = artifacts.iter().filter(|row| row.result == "imported").count();
    let app = fixture::app_with_artifacts(
        vec![fixture::title("title-1", "Droned", MediaFacet::Series)],
        vec![fixture::collection("season-1", "title-1", "1")],
        (1..=episodes.max(2))
            .map(|n| fixture::episode(&id(n), "title-1", "season-1", "1", &n.to_string()))
            .collect(),
        artifacts,
    );
    let download = fixture::tracked_download("title-1", "series", release);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(verify_import(&app, &download, imported))
        .expect("verification")
}

fn outcome(given: &Value) -> bool {
    let expected_ids: Vec<u64> = given["tracked_download"]["remote_episode"]["episodes"]
        .as_array()
        .expect("episodes")
        .iter()
        .map(|episode| episode["id"].as_u64().expect("episode id"))
        .collect();
    let count = expected_ids.len() as u64;
    let numbers: String = (1..=count).map(|n| format!("E{n:02}")).collect();
    let release = match given["most_recent_history_for_download_id"]["source_title"].as_str() {
        Some(title) => title.to_string(),
        None if count == 0 => "Droned.HDTV".to_string(),
        None => format!("Droned.S01{numbers}.HDTV"),
    };

    let mut rows: Vec<Row> = Vec::new();
    for result in given["process_path_results"].as_array().expect("results") {
        let path = result["path"].as_str().expect("path");
        let file = path.rsplit('\\').next().expect("file name");
        let failed = !result["errors"].as_array().expect("errors").is_empty();
        let label = match (result["approved"].as_bool().expect("approved"), failed) {
            (true, false) => "imported",
            (true, true) => "skipped",
            (false, _) => "rejected",
        };
        let episodes: Vec<u64> = match result["episodes"].as_array() {
            Some(ids) => ids.iter().map(|id| id.as_u64().expect("episode id").max(1)).collect(),
            None => {
                assert!(file.contains("S01E01"), "{file}");
                vec![1]
            }
        };
        rows.extend(episodes.into_iter().map(|n| (n, file.to_string(), label)));
    }
    if given["tracked_download_already_imported"] == true {
        let earlier = expected_ids.iter().filter(|id| **id > 0);
        rows.extend(earlier.map(|n| (*n, format!("Droned.S01E{n:02}.mkv"), "imported")));
    }

    let verdict = verified(&release, count, &rows);
    if !verdict && count > 0 {
        rows.extend((1..=count).map(|n| (n, format!("Droned.S01E{n:02}.mkv"), "imported")));
        assert!(verified(&release, count, &rows), "every episode imported must verify: {release}");
    }
    verdict
}

#[test]
fn son_import_verify() {
    let Some(mut suite) = Suite::open("scryer-application::parity_import::son_import_verify") else { return };
    let cases: Vec<Value> =
        corpus("corpus/reference/sonarr/import/Download.CompletedDownloadServiceTests.ImportFixture.json");
    for case in &cases {
        let id = case["id"].as_str().expect("case id");
        if !suite.wants(id) {
            continue;
        }
        let verdict = outcome(&case["input"]["given"]);
        let expect = &case["expect"];
        suite.check(
            id,
            json!({"imported": expect["state"] == "Imported", "events": expect["events"]}),
            json!({
                "imported": verdict,
                "events": {"DownloadCompletedEvent": u8::from(verdict)},
            }),
        );
    }
    suite.finish();
}
