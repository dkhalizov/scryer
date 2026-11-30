//! Parity net, area `maintenance`, stream "deletion" (P54, groups
//! maintenance-5 and maintenance-6): collection DELETE actions and their
//! fail-closed behaviour on unreadable state, driven through the real
//! maintenance executor on in-memory repositories (P53 seam
//! `parity_support::maintenance`, `lib_tests/parity_maintenance.rs`).
//!
//! Suites:
//! - `mnt_episode_delete`: sonarr_episode_delete.json op `UnmonitorDeleteEpisodes`
//!   (0100, 0101, 0102, 0116..0120).
//! - `mnt_arr_delete`: radarr_action.json / sonarr_action.json op
//!   `*_handle_action` (0004, 0006, 0045, 0058, 0062, 0063, 0064).
//!
//! Translation, Maintainerr -> Scryer:
//!
//! | Maintainerr | Scryer |
//! |---|---|
//! | the collection item (episode / show / movie) | a destructive maintenance rule that matches that subject: episode -> `UnmonitorScopeDeleteFiles` on an episode subject, show and movie -> `DeleteTitleAndFiles` on the title. The rule is created, evaluated, armed and run through `run_lifecycle_action_handling_job` |
//! | arr episode N, `episodeFileId` F | an episode of season `seasonNumber` with episode number `episodeNumber`; every episode of one F shares one media file row and one file on disk |
//! | `recheck[N]` (the fresh read after a failed unmonitor) | the state the store holds: `monitored` and `episodeFileId` of the recheck replace the episode's own (Scryer never re-reads after a failed write, so staging the post-failure state is the faithful scenario). `recheck` undefined: the episode keeps its own state |
//! | `unmonitorFails` | the episode's monitoring write fails (the stored flag stays); an episode already unmonitored needs no write |
//! | `deleteFails` | the file's folder is read-only (unix), so removing the file fails |
//! | `sonarrEpisodeFiles` / `sonarrEpisodes` unreadable (0062, 0063) | the title's media files / episodes cannot be listed |
//! | Radarr / Sonarr lookup fails (0004, 0045) | every title read fails after the rule was armed |
//! | `deletedFiles` | arr file ids whose file is gone from disk |
//! | `unmonitored` | arr episode ids whose stored flag is `false` |
//! | `result` | the pass completed and every candidate of the rule ended `Succeeded` |
//! | `deleteAttempts` | arr file ids of candidates whose action ran (executed or failed; held, canceled and unrun candidates did not attempt) |
//! | `sonarr.delete` / `deleteShow` / `deleteMovie` | the title is gone |
//! | `sonarr.unmonitorSeasons` | a season collection is unmonitored |
//! | `sonarr.UnmonitorDeleteEpisodes` object | `deleteFiles`: the target's file is gone; `false`: neither unmonitored nor deleted |
//! | `radarr.deleteMovie.addImportExclusion` | at least one list exclusion exists (Scryer's maintenance deletion adds none; D29) |
//! | `radarr.updateMovie` | the title still exists, unmonitored (merely updated, not deleted) |
//!
//! Ignored expect keys: `warned` (log, D36), `episodesRead` (arr API read
//! count, probe-count class of D104), `mediaServerDeleteFromDisk` (Scryer never
//! deletes through a media server, D32).
//!
//! Unstaged parts: `recheck: undefined` (0118) cannot make Scryer's re-read
//! fail, because Scryer does not re-read after a failed write; the case is the
//! failed-write half only.
//!
//! Unmapped (tests: []):
//! - 0096, 0097: Sonarr API reads (`getEpisodes` request path, a raised read
//!   error); the Scryer counterpart reads its own store, no request to compare.
//! - 0127..0129 and the remaining groups: see `maintenance.rs`.

use scryer_application::parity_support::maintenance::{Action, Fixture, Handled};
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DIR: &str = "corpus/reference/maintainerr/maintenance";

pub(super) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

fn undefined(v: &Value) -> bool {
    v["$undefined"] == true
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fault {
    None,
    Files,
    Episodes,
}

pub(super) struct Ep {
    pub(super) arr_id: i64,
    pub(super) number: Option<i64>,
    pub(super) file: Option<i64>,
    pub(super) monitored: bool,
    pub(super) air: Option<String>,
}

pub(super) struct Scenario {
    pub(super) season: Option<i64>,
    pub(super) eps: Vec<Ep>,
    pub(super) targets: Vec<i64>,
    pub(super) unmonitor_fails: Vec<i64>,
    pub(super) delete_fails: Vec<i64>,
    pub(super) fault: Fault,
}

#[derive(Default, Debug)]
pub(super) struct Observed {
    pub(super) unmonitored: Vec<i64>,
    pub(super) deleted_files: Vec<i64>,
    pub(super) attempted_files: Vec<i64>,
    pub(super) result: bool,
    pub(super) acted: bool,
    pub(super) title_gone: bool,
    pub(super) season_unmonitored: bool,
    pub(super) exclusions: usize,
    pub(super) folder_kept: bool,
    pub(super) title_kept_with_siblings: bool,
}

fn file_path(file: i64) -> String {
    format!("Parity Series/f{file}/file.mkv")
}

pub(super) async fn run_episodes(s: &Scenario) -> Observed {
    let fx = Fixture::new(MediaFacet::Series, "Parity Series").await;
    let collection = fx.add_season(s.season.unwrap_or(1) as i32).await;
    let mut ids: BTreeMap<i64, String> = BTreeMap::new();
    for e in &s.eps {
        let id = fx
            .add_episode(&collection, s.season.map(|n| n as i32), e.number.map(|n| n as i32), e.air.as_deref(), e.monitored)
            .await;
        ids.insert(e.arr_id, id);
    }
    let mut files: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for e in &s.eps {
        if let Some(f) = e.file {
            files.entry(f).or_default().push(ids[&e.arr_id].clone());
        }
    }
    for (f, linked) in &files {
        fx.add_file(&file_path(*f), linked).await;
    }
    let targets: Vec<String> = s.targets.iter().map(|t| ids[t].clone()).collect();
    fx.arm(Action::UnmonitorAndDeleteFiles, &targets).await;
    let failing: Vec<String> = s.unmonitor_fails.iter().map(|t| ids[t].clone()).collect();
    fx.fail_unmonitor(&failing).await;
    for f in &s.delete_fails {
        fx.lock_file(&file_path(*f));
    }
    match s.fault {
        Fault::Files => fx.fail_file_reads().await,
        Fault::Episodes => fx.fail_episode_reads().await,
        Fault::None => {}
    }
    let handled: Handled = fx.handle().await;
    let candidates = fx.candidates().await;
    let mut o = Observed {
        title_gone: !fx.title_exists().await,
        exclusions: fx.list_exclusions(),
        folder_kept: s.targets.iter().filter_map(|t| s.eps.iter().find(|e| e.arr_id == *t)).filter_map(|e| e.file).all(|f| fx.file_on_disk(&format!("Parity Series/f{f}"))),
        title_kept_with_siblings: fx.title_exists().await && {
            let mut kept = true;
            for e in s.eps.iter().filter(|e| !s.targets.contains(&e.arr_id) && e.monitored) {
                kept &= fx.episode_monitored(&ids[&e.arr_id]).await == Some(true);
            }
            kept
        },
        season_unmonitored: fx.season_monitored(&collection).await == Some(false),
        result: handled.completed && !candidates.is_empty() && candidates.iter().all(|c| c.state == "Succeeded"),
        ..Observed::default()
    };
    for e in &s.eps {
        if fx.episode_monitored(&ids[&e.arr_id]).await == Some(false) {
            o.unmonitored.push(e.arr_id);
        }
    }
    for f in files.keys() {
        if !fx.file_on_disk(&file_path(*f)) {
            o.deleted_files.push(*f);
        }
    }
    let attempts = handled.executed + handled.failed;
    if attempts > 0 {
        // Targets whose candidate ran, in the order the case lists them.
        o.attempted_files = s
            .eps
            .iter()
            .filter(|e| s.targets.contains(&e.arr_id))
            .filter_map(|e| e.file)
            .take(attempts)
            .collect();
        o.attempted_files.sort();
        o.attempted_files.dedup();
    }
    // Initially unmonitored episodes are not "unmonitored by the action".
    o.acted = o.deleted_files.iter().any(|f| files.contains_key(f))
        || s.eps.iter().any(|e| e.monitored && o.unmonitored.contains(&e.arr_id));
    o
}

fn sorted(mut v: Vec<i64>) -> Value {
    v.sort();
    json!(v)
}

fn ints(v: &Value) -> Vec<i64> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
}

fn scenario_from_given(g: &Value) -> Scenario {
    let season = g["seasonNumber"].as_i64();
    let air = g["airDate"]["$date"].as_str().map(|d| d[..10].to_string());
    let recheck = &g["recheck"];
    let mut eps: Vec<Ep> = match g["episodes"].as_array() {
        Some(list) => list
            .iter()
            .map(|e| Ep {
                arr_id: e["id"].as_i64().unwrap(),
                number: e["episodeNumber"].as_i64(),
                file: e["episodeFileId"].as_i64(),
                monitored: e["monitored"].as_bool().unwrap_or(true),
                air: e["airDate"].as_str().map(str::to_string),
            })
            .collect(),
        None => vec![Ep { arr_id: 1, number: ints(&g["episodeNumbers"]).first().copied(), file: Some(1), monitored: true, air: None }],
    };
    for e in &mut eps {
        let r = &recheck[e.arr_id.to_string()];
        if r.is_object() && !undefined(r) {
            e.monitored = r["monitored"].as_bool().unwrap_or(true);
            if let Some(f) = r["episodeFileId"].as_i64() {
                e.file = Some(f);
            }
        }
    }
    let numbers = ints(&g["episodeNumbers"]);
    let targets = eps
        .iter()
        .filter(|e| if numbers.is_empty() { air.is_none() || e.air == air } else { e.number.is_some_and(|n| numbers.contains(&n)) })
        .map(|e| e.arr_id)
        .collect();
    Scenario {
        season,
        targets,
        unmonitor_fails: ints(&g["unmonitorFails"]),
        delete_fails: ints(&g["deleteFails"]),
        eps,
        fault: Fault::None,
    }
}

const EPISODE_DELETE_CASES: &[&str] = &[
    "MNT-MAINTENANCE-0100", "MNT-MAINTENANCE-0101", "MNT-MAINTENANCE-0102",
    "MNT-MAINTENANCE-0116", "MNT-MAINTENANCE-0117", "MNT-MAINTENANCE-0118",
    "MNT-MAINTENANCE-0119", "MNT-MAINTENANCE-0120",
];

#[test]
fn mnt_episode_delete() {
    let Some(mut suite) = Suite::open("scryer-application::parity_maintenance::mnt_episode_delete") else { return };
    let cases: Vec<Value> = corpus(&format!("{DIR}/sonarr_episode_delete.json"));
    let rt = runtime();
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !EPISODE_DELETE_CASES.contains(&id) || !suite.wants(id) {
            continue;
        }
        let o = rt.block_on(run_episodes(&scenario_from_given(&case["input"]["given"])));
        let observed = json!({
            "deletedFiles": sorted(o.deleted_files.clone()),
            "unmonitored": sorted(o.unmonitored.clone()),
            "deleteAttempts": sorted(o.attempted_files.clone()),
            "result": o.result,
        });
        let mut expected = serde_json::Map::new();
        let mut actual = serde_json::Map::new();
        for key in ["deletedFiles", "unmonitored", "deleteAttempts", "result"] {
            if case["expect"].get(key).is_some() {
                let want = &case["expect"][key];
                expected.insert(key.to_string(), if want.is_array() { sorted(ints(want)) } else { want.clone() });
                actual.insert(key.to_string(), observed[key].clone());
            }
        }
        suite.check(id, Value::Object(expected), Value::Object(actual));
    }
    suite.finish();
}

const ARR_DELETE_CASES: &[&str] = &[
    "MNT-MAINTENANCE-0004", "MNT-MAINTENANCE-0006", "MNT-MAINTENANCE-0045", "MNT-MAINTENANCE-0058",
    "MNT-MAINTENANCE-0062", "MNT-MAINTENANCE-0063", "MNT-MAINTENANCE-0064",
];

/// A show or movie DELETE through the title rule; `fail_reads` breaks every
/// title read after arming.
pub(super) struct TitleRun {
    pub(super) title_gone: bool,
    pub(super) title_monitored: Option<bool>,
    pub(super) file_gone: bool,
    pub(super) season_unmonitored: bool,
    pub(super) acted_episode: bool,
    pub(super) exclusions: usize,
    pub(super) all_succeeded: bool,
}

pub(super) async fn run_title(facet: MediaFacet, fail_reads: bool) -> TitleRun {
    let fx = Fixture::new(facet.clone(), "Parity Title").await;
    let file;
    let mut season = None;
    let mut episode = None;
    if facet == MediaFacet::Movie {
        file = fx.add_file("Parity Title/movie.mkv", &[]).await;
    } else {
        let s = fx.add_season(1).await;
        let e = fx.add_episode(&s, Some(1), Some(1), None, true).await;
        file = fx.add_file("Parity Title/S01E01.mkv", std::slice::from_ref(&e)).await;
        season = Some(s);
        episode = Some(e);
    }
    let _ = file;
    fx.arm(Action::DeleteTitle, &[]).await;
    if fail_reads {
        fx.fail_title_reads();
    }
    let handled = fx.handle().await;
    let path = if facet == MediaFacet::Movie { "Parity Title/movie.mkv" } else { "Parity Title/S01E01.mkv" };
    let candidates = fx.candidates().await;
    let title_gone = !fx.title_exists().await;
    TitleRun {
        all_succeeded: handled.completed && !candidates.is_empty() && candidates.iter().all(|c| c.state == "Succeeded"),
        file_gone: !fx.file_on_disk(path),
        title_monitored: fx.title_monitored().await,
        season_unmonitored: match &season {
            Some(s) => fx.season_monitored(s).await == Some(false),
            None => false,
        },
        acted_episode: match &episode {
            Some(e) => fx.episode_monitored(e).await == Some(false),
            None => false,
        },
        exclusions: fx.list_exclusions(),
        title_gone,
    }
}

#[test]
fn mnt_arr_delete() {
    let Some(mut suite) = Suite::open("scryer-application::parity_maintenance::mnt_arr_delete") else { return };
    let mut cases: Vec<Value> = corpus(&format!("{DIR}/radarr_action.json"));
    cases.extend(corpus::<Vec<Value>>(&format!("{DIR}/sonarr_action.json")));
    let rt = runtime();
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !ARR_DELETE_CASES.contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let expect = &case["expect"];
        match id {
            // Movie DELETE: removed with its files; list exclusions per the collection setting.
            "MNT-MAINTENANCE-0006" => {
                let r = rt.block_on(run_title(MediaFacet::Movie, false));
                let call = &expect["radarr"]["deleteMovie"];
                suite.check(
                    id,
                    json!({"deleteMovie": {"addImportExclusion": call["addImportExclusion"], "deleteFiles": call["deleteFiles"]}, "updateMovie": expect["radarr"]["updateMovie"]}),
                    json!({"deleteMovie": {"addImportExclusion": r.exclusions > 0, "deleteFiles": r.title_gone && r.file_gone},
                           "updateMovie": !r.title_gone && r.title_monitored == Some(false)}),
                );
            }
            // Transient lookup failure: nothing is deleted, the result is false.
            "MNT-MAINTENANCE-0004" => {
                let r = rt.block_on(run_title(MediaFacet::Movie, true));
                suite.check(
                    id,
                    json!({"deleteMovie": expect["radarr"]["deleteMovie"], "updateMovie": expect["radarr"]["updateMovie"], "result": expect["result"]}),
                    json!({"deleteMovie": r.title_gone || r.file_gone, "updateMovie": !r.title_gone && r.title_monitored == Some(false), "result": r.all_succeeded}),
                );
            }
            "MNT-MAINTENANCE-0045" => {
                let r = rt.block_on(run_title(MediaFacet::Series, true));
                let s = &expect["sonarr"];
                suite.check(
                    id,
                    json!({"UnmonitorDeleteEpisodes": s["UnmonitorDeleteEpisodes"], "delete": s["delete"], "deleteShow": s["deleteShow"], "unmonitorSeasons": s["unmonitorSeasons"], "result": expect["result"]}),
                    json!({"UnmonitorDeleteEpisodes": r.acted_episode || r.file_gone, "delete": r.title_gone, "deleteShow": r.title_gone, "unmonitorSeasons": r.season_unmonitored, "result": r.all_succeeded}),
                );
            }
            "MNT-MAINTENANCE-0058" | "MNT-MAINTENANCE-0064" | "MNT-MAINTENANCE-0062" | "MNT-MAINTENANCE-0063" => {
                let numbered = !undefined(&given["media"]["mediaData"]["index"]);
                let mut s = Scenario {
                    season: numbered.then_some(2),
                    eps: vec![
                        Ep { arr_id: 1, number: numbered.then_some(3), file: Some(1), monitored: true, air: None },
                        Ep { arr_id: 2, number: numbered.then_some(4), file: Some(2), monitored: true, air: None },
                    ],
                    targets: vec![1],
                    unmonitor_fails: vec![],
                    delete_fails: vec![],
                    fault: Fault::None,
                };
                if id.ends_with("0062") {
                    s.fault = Fault::Files;
                }
                if id.ends_with("0063") {
                    s.fault = Fault::Episodes;
                }
                let o = rt.block_on(run_episodes(&s));
                let call = &expect["sonarr"]["UnmonitorDeleteEpisodes"];
                if call.is_object() {
                    // Episode DELETE: unmonitor + delete its file, nothing else (the sibling keeps its file).
                    suite.check(
                        id,
                        json!({"deleteFiles": call["deleteFiles"], "unmonitored": [1], "siblingFileKept": true,
                               "delete": expect["sonarr"]["delete"], "deleteShow": expect["sonarr"]["deleteShow"],
                               "unmonitorSeasons": expect["sonarr"]["unmonitorSeasons"]}),
                        json!({"deleteFiles": o.deleted_files.contains(&1), "unmonitored": sorted(o.unmonitored.clone()),
                               "siblingFileKept": !o.deleted_files.contains(&2),
                               "unmonitorSeasons": o.season_unmonitored,
                               "delete": o.title_gone, "deleteShow": o.title_gone}),
                    );
                } else {
                    // No call made: nothing unmonitored, nothing deleted.
                    suite.check(id, json!({"UnmonitorDeleteEpisodes": false}), json!({"UnmonitorDeleteEpisodes": o.acted}));
                }
            }
            _ => unreachable!(),
        }
    }
    suite.finish();
}

/// A movie DELETE with the download client and submission store watched.
/// Returns (the delete ran, the client was never touched).
pub(super) fn movie_delete_with_download_spy() -> (bool, bool) {
    runtime().block_on(async {
        let fx = Fixture::with_download_spy(MediaFacet::Movie, "Parity Title").await;
        fx.add_file("Parity Title/movie.mkv", &[]).await;
        fx.arm(Action::DeleteTitle, &[]).await;
        let handled = fx.handle().await;
        (handled.completed && handled.executed > 0, fx.download_client_untouched().await)
    })
}
