//! Parity net, area `maintenance`, stream "deletion" (P54, groups
//! maintenance-5 and maintenance-6): collection DELETE actions and their
//! fail-closed behaviour on unreadable state, driven through the real
//! maintenance executor on in-memory repositories (P53 seam
//! `parity_support::maintenance`, `lib_tests/parity_maintenance.rs`).
//!
//! Suites:
//! - `mnt_episode_delete`: sonarr_episode_delete.json op `UnmonitorDeleteEpisodes`
//!   (0100, 0101, 0102, 0116..0120) and op `getEpisodes` (0096, 0097, see below).
//! - `mnt_arr_delete`: radarr_action.json / sonarr_action.json op
//!   `*_handle_action` (0004, 0006, 0045, 0058, 0062, 0063, 0064).
//! - `mnt_collection_handling`, `mnt_collection_worker`: see the section at the
//!   end of this file.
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
//! | `collection.listExclusions` | the title-delete rule's `add_list_exclusion` (P59); the title then carries a TMDB id |
//! | `radarr.deleteMovie.addImportExclusion` | at least one list exclusion exists after the delete |
//! | `radarr.updateMovie` | the title still exists, unmonitored (merely updated, not deleted) |
//!
//! `executorReached` (a key added to every "nothing happens" case, true on both
//! sides): a candidate exists and the pass aborted or executed, held, failed or
//! canceled it. Without it, a scenario that never reached the executor would
//! pass as "nothing was deleted". A fixture panic is recorded as `SEAM: <why>`
//! for that id only.
//!
//! Ignored expect keys: `warned` (log, D36), `episodesRead` (arr API read
//! count, probe-count class of D104), `mediaServerDeleteFromDisk` (Scryer never
//! deletes through a media server, D32).
//!
//! Unstaged parts: `recheck: undefined` (0118) cannot make Scryer's re-read
//! fail, because Scryer does not re-read after a failed write; the case is the
//! failed-write half only.
//!
//! `getEpisodes` (D155): Scryer reads episodes from its own store, so the arr
//! request itself is not compared, its effect is. 0096 (season 0 is asked for as
//! season 0, not dropped as "no season"): an episode of season 0 is a complete
//! identity, so its action runs; an episode with no season is refused (0064).
//! 0097 (the read raises): the pass does not succeed and nothing is touched.
//!
//! Unmapped (tests: []): 0127..0129 and the remaining groups: see
//! `maintenance.rs`.

use scryer_application::parity_support::maintenance::{Action, Fixture, Handled};
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DIR: &str = "corpus/reference/maintainerr/maintenance";

pub(super) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// Runs a scenario on a fresh runtime; a panic in the fixture (a seam that
/// could not be staged) comes back as text, so one case cannot take the suite
/// down with it.
pub(super) fn run<F: std::future::Future>(fut: F) -> Result<F::Output, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime().block_on(fut))).map_err(|p| {
        p.downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".to_string())
    })
}

/// `run`, recording `SEAM: ..` for the id and skipping to the next case on failure.
macro_rules! seam {
    ($suite:expr, $id:expr, $fut:expr) => {
        match run($fut) {
            Ok(v) => v,
            Err(e) => {
                $suite.record($id, false, format!("SEAM: {e}"));
                continue;
            }
        }
    };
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
    pub(super) reached: bool,
}

/// One season-named folder per file: a non-season folder holding media reads
/// as another title's folder, and the title folder claim refuses it. Separate
/// folders keep `lock_file` (a read-only parent) to one file.
fn file_dir(file: i64) -> String {
    format!("Parity Series/Season {file}")
}

fn file_path(file: i64) -> String {
    format!("{}/file.mkv", file_dir(file))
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
        reached: handled.reached && !candidates.is_empty(),
        title_gone: !fx.title_exists().await,
        exclusions: fx.list_exclusions(),
        folder_kept: s.targets.iter().filter_map(|t| s.eps.iter().find(|e| e.arr_id == *t)).filter_map(|e| e.file).all(|f| fx.file_on_disk(&file_dir(f))),
        title_kept_with_siblings: fx.title_exists().await && {
            let mut kept = true;
            // Episodes sharing a target's file are unmonitored with it (P59).
            let target_files: Vec<i64> = s.eps.iter().filter(|e| s.targets.contains(&e.arr_id)).filter_map(|e| e.file).collect();
            for e in s.eps.iter().filter(|e| !s.targets.contains(&e.arr_id) && e.monitored && !e.file.is_some_and(|f| target_files.contains(&f))) {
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
    "MNT-MAINTENANCE-0096",
    "MNT-MAINTENANCE-0097",
    "MNT-MAINTENANCE-0100",
    "MNT-MAINTENANCE-0101",
    "MNT-MAINTENANCE-0102",
    "MNT-MAINTENANCE-0116",
    "MNT-MAINTENANCE-0117",
    "MNT-MAINTENANCE-0118",
    "MNT-MAINTENANCE-0119",
    "MNT-MAINTENANCE-0120",
];

#[test]
fn mnt_episode_delete() {
    let Some(mut suite) = Suite::open("scryer-application::parity_maintenance::mnt_episode_delete") else { return };
    let cases: Vec<Value> = corpus(&format!("{DIR}/sonarr_episode_delete.json"));
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !EPISODE_DELETE_CASES.contains(&id) || !suite.wants(id) {
            continue;
        }
        if case["input"]["op"] == "getEpisodes" {
            let given = &case["input"]["given"];
            let throws = !case["expect"]["throws"].is_null();
            let s = Scenario {
                season: given["seasonNumber"].as_i64(),
                eps: vec![Ep {
                    arr_id: 1,
                    number: Some(1),
                    file: Some(1),
                    monitored: true,
                    air: None,
                }],
                targets: vec![1],
                unmonitor_fails: vec![],
                delete_fails: vec![],
                fault: if throws { Fault::Episodes } else { Fault::None },
            };
            let o = seam!(suite, id, run_episodes(&s));
            let touched = if throws { vec![] } else { vec![1] };
            suite.check(
                id,
                json!({"executorReached": true, "result": !throws, "unmonitored": touched, "deletedFiles": touched}),
                json!({"executorReached": o.reached, "result": o.result, "unmonitored": o.unmonitored, "deletedFiles": o.deleted_files}),
            );
            continue;
        }
        let o = seam!(suite, id, run_episodes(&scenario_from_given(&case["input"]["given"])));
        let observed = json!({
            "deletedFiles": sorted(o.deleted_files.clone()),
            "unmonitored": sorted(o.unmonitored.clone()),
            "deleteAttempts": sorted(o.attempted_files.clone()),
            "result": o.result,
        });
        // The executor must have looked at the candidate, or "nothing deleted" proves nothing.
        let mut expected = serde_json::Map::from_iter([("executorReached".to_string(), json!(true))]);
        let mut actual = serde_json::Map::from_iter([("executorReached".to_string(), json!(o.reached))]);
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
    pub(super) reached: bool,
}

/// `list_exclusions`: the collection's `listExclusions`, the rule's
/// `add_list_exclusion` (the title then carries a TMDB id, as an arr-tracked
/// one always does).
pub(super) async fn run_title(facet: MediaFacet, fail_reads: bool, list_exclusions: bool) -> TitleRun {
    let fx = Fixture::new(facet.clone(), "Parity Title").await;
    if list_exclusions {
        fx.set_external_id("tmdb", "1").await;
    }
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
    fx.arm(if list_exclusions { Action::DeleteTitleExcludingFromLists } else { Action::DeleteTitle }, &[]).await;
    if fail_reads {
        fx.fail_title_reads();
    }
    let handled = fx.handle().await;
    let path = if facet == MediaFacet::Movie { "Parity Title/movie.mkv" } else { "Parity Title/S01E01.mkv" };
    let candidates = fx.candidates().await;
    let title_gone = !fx.title_exists().await;
    TitleRun {
        reached: handled.reached && !candidates.is_empty(),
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
                let list_exclusions = given["collection"]["listExclusions"] == true;
                let r = seam!(suite, id, run_title(MediaFacet::Movie, false, list_exclusions));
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
                let r = seam!(suite, id, run_title(MediaFacet::Movie, true, false));
                suite.check(
                    id,
                    json!({"executorReached": true, "deleteMovie": expect["radarr"]["deleteMovie"], "updateMovie": expect["radarr"]["updateMovie"], "result": expect["result"]}),
                    json!({"executorReached": r.reached, "deleteMovie": r.title_gone || r.file_gone, "updateMovie": !r.title_gone && r.title_monitored == Some(false), "result": r.all_succeeded}),
                );
            }
            "MNT-MAINTENANCE-0045" => {
                let r = seam!(suite, id, run_title(MediaFacet::Series, true, false));
                let s = &expect["sonarr"];
                suite.check(
                    id,
                    json!({"executorReached": true, "UnmonitorDeleteEpisodes": s["UnmonitorDeleteEpisodes"], "delete": s["delete"], "deleteShow": s["deleteShow"], "unmonitorSeasons": s["unmonitorSeasons"], "result": expect["result"]}),
                    json!({"executorReached": r.reached, "UnmonitorDeleteEpisodes": r.acted_episode || r.file_gone, "delete": r.title_gone, "deleteShow": r.title_gone, "unmonitorSeasons": r.season_unmonitored, "result": r.all_succeeded}),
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
                let o = seam!(suite, id, run_episodes(&s));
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
                    suite.check(
                        id,
                        json!({"executorReached": true, "UnmonitorDeleteEpisodes": false}),
                        json!({"executorReached": o.reached, "UnmonitorDeleteEpisodes": o.acted}),
                    );
                }
            }
            _ => unreachable!(),
        }
    }
    suite.finish();
}

/// A movie DELETE with the download client and submission store watched.
/// Returns (the delete ran, the client was never touched).
pub(super) fn movie_delete_with_download_spy() -> Result<(bool, bool), String> {
    run(async {
        let fx = Fixture::with_download_spy(MediaFacet::Movie, "Parity Title").await;
        fx.add_file("Parity Title/movie.mkv", &[]).await;
        fx.arm(Action::DeleteTitle, &[]).await;
        let handled = fx.handle().await;
        (handled.completed && handled.executed > 0, fx.download_client_untouched().await)
    })
}

// ── Collection handler and worker (P54 maintenance-7, maintenance-10) ───────
//
// Suites `mnt_collection_handling` (collection_handler.json 0136, 0137, 0138,
// 0141..0144) and `mnt_collection_worker` (collection_worker.json 0165, 0173,
// 0177). Same executor and fixture as above; additionally:
//
// | Maintainerr | Scryer |
// |---|---|
// | `handled` / `radarrResult: true` | the movie rule's candidate ends `Succeeded` |
// | `failed` / `radarrResult: false` | the action ran and failed (a read-only folder makes the file delete fail; unix) |
// | `removeFromCollection` n | the number of candidates that left the rule's membership by succeeding |
// | `logRecord` | an action run finished `Succeeded` (Scryer also writes a run row for a failed attempt; only the success record is the "handled" log) |
// | `itemExists: false` (0143, D155: Scryer keeps its own catalog and never asks the media server) | the title left the catalog after the rule was armed; `removed-missing` = the candidate is canceled and nothing ran; `removeFromCollection` = the candidate is no longer open |
// | `itemExists` throws (0144) | no staging: Scryer has no existence check that could fail. Compared is the outcome: the action failed and the candidate stays |
// | media server `scanFolder` {folder} | the folder a connected media server was asked to refresh, in the server's path namespace: the library root is mapped to the dirname of `folder` |
// | `scanFolder` throws (0141) | the media server's refresh request fails |
// | `deleteAfterDays` N, `dueCutoff` now-N days | the candidate's `due_at - first_matched_at` equals N days (the grace) |
// | rule-owned member, last evaluation failed (0173) | a candidate whose matcher now cannot decide (unknown); acted on = its title is gone |
// | member whose handling throws (0177) | a title whose reads fail at execution (held); `handleCalls` = candidates the pass processed, the failed event = candidates that did not succeed |
//
// Ignored: `order` (0136, 0137, 0138: the sequence of calls; Scryer records the
// run, not the call order), `saveCollection` (handled-bytes counter, no
// counterpart), `libraryId` of `scanFolder` (Scryer's refresh is not scoped to
// a media-server library), `warned` and `seerrSync` (log and Seerr
// bookkeeping). 0173's manual member has no counterpart (every Scryer member
// is rule-owned), so only the rule-owned member is compared.
//
// Elsewhere: 0155 (requests kept on a movie DELETE) runs on the real request
// store in `crates/scryer/tests/parity_flow.rs`. Waived: 0140 (D155).

const HANDLER_CASES: &[&str] = &[
    "MNT-MAINTENANCE-0136",
    "MNT-MAINTENANCE-0137",
    "MNT-MAINTENANCE-0138",
    "MNT-MAINTENANCE-0141",
    "MNT-MAINTENANCE-0142",
    "MNT-MAINTENANCE-0143",
    "MNT-MAINTENANCE-0144",
];

struct MovieRun {
    succeeded: usize,
    failed: usize,
    all_succeeded: bool,
    run_logged: bool,
    refreshed: Vec<String>,
}

async fn run_movie(folder: &str, server_root: Option<&str>, refresh_fails: bool, lock: bool) -> MovieRun {
    let mut fx = Fixture::new(MediaFacet::Movie, "Parity Movie").await;
    let file = format!("{folder}/{folder}.mkv");
    fx.add_file(&file, &[]).await;
    if let Some(root) = server_root {
        fx.connect_media_server(root, refresh_fails);
    }
    fx.arm(Action::DeleteTitle, &[]).await;
    if lock {
        fx.lock_file(&file);
    }
    let handled = fx.handle().await;
    let candidates = fx.candidates().await;
    MovieRun {
        succeeded: candidates.iter().filter(|c| c.state == "Succeeded").count(),
        failed: handled.failed,
        all_succeeded: handled.completed && !candidates.is_empty() && candidates.iter().all(|c| c.state == "Succeeded"),
        run_logged: fx.succeeded_runs().await > 0,
        refreshed: fx.refreshed_folders(),
    }
}

/// `(dirname, last component)` of a Windows or POSIX path.
fn split_path(path: &str) -> (String, String) {
    let i = path.rfind(['/', '\\']).expect("a path with a separator");
    (path[..i].to_string(), path[i + 1..].to_string())
}

#[test]
fn mnt_collection_handling() {
    let Some(mut suite) = Suite::open("scryer-application::parity_maintenance::mnt_collection_handling") else { return };
    let cases: Vec<Value> = corpus(&format!("{DIR}/collection_handler.json"));
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !HANDLER_CASES.contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let expect = &case["expect"];
        match id {
            "MNT-MAINTENANCE-0136" => {
                let r = seam!(suite, id, run_movie("Movie A (2021)", None, false, false));
                suite.check(
                    id,
                    json!({"result": expect["result"], "removeFromCollection": expect["removeFromCollection"]}),
                    json!({"result": if r.all_succeeded { "handled" } else { "failed" }, "removeFromCollection": r.succeeded}),
                );
            }
            "MNT-MAINTENANCE-0137" | "MNT-MAINTENANCE-0138" => {
                let (folder, name) = split_path(&split_path(given["itemPath"].as_str().unwrap()).0);
                let r = seam!(suite, id, run_movie(&name, Some(&folder), false, false));
                suite.check(
                    id,
                    json!({"result": "handled", "scanFolder": expect["scanFolder"]["folder"]}),
                    json!({"result": if r.all_succeeded { "handled" } else { "failed" },
                           "scanFolder": r.refreshed.first().map_or(json!(false), |f| json!(f))}),
                );
            }
            "MNT-MAINTENANCE-0141" => {
                let r = seam!(suite, id, run_movie("Movie A (2021)", Some("/media/movies"), true, false));
                suite.check(
                    id,
                    json!({"result": expect["result"]}),
                    json!({"result": if r.all_succeeded { "handled" } else { "failed" }}),
                );
            }
            "MNT-MAINTENANCE-0142" => {
                let r = seam!(suite, id, run_movie("Movie A (2021)", None, false, true));
                suite.check(
                    id,
                    json!({"logRecord": expect["logRecord"], "removeFromCollection": expect["removeFromCollection"], "result": expect["result"]}),
                    json!({"logRecord": r.run_logged, "removeFromCollection": r.succeeded,
                           "result": if r.all_succeeded { "handled" } else if r.failed > 0 { "failed" } else { "held" }}),
                );
            }
            "MNT-MAINTENANCE-0143" => {
                let (handled, ends, logged) = seam!(suite, id, async {
                    let fx = Fixture::new(MediaFacet::Series, "Parity Series").await;
                    let season = fx.add_season(1).await;
                    let episode = fx.add_episode(&season, Some(1), Some(1), None, true).await;
                    fx.add_file("Parity Series/S01E01.mkv", &[episode]).await;
                    fx.arm(Action::DeleteTitle, &[]).await;
                    fx.remove_title().await;
                    let handled = fx.handle().await;
                    (
                        handled,
                        fx.candidates().await,
                        fx.succeeded_runs().await > 0,
                    )
                });
                let gone = !ends.is_empty()
                    && ends
                        .iter()
                        .all(|c| c.state == "Canceled" && c.reason == "title_missing");
                suite.check(
                    id,
                    json!({"result": expect["result"], "removeFromCollection": true, "logRecord": expect["logRecord"]}),
                    json!({"result": if gone && handled.canceled > 0 && handled.executed == 0 { json!("removed-missing") } else { json!(format!("{handled:?} {ends:?}")) },
                           "removeFromCollection": gone, "logRecord": logged}),
                );
            }
            "MNT-MAINTENANCE-0144" => {
                let r = seam!(suite, id, run_movie("Movie A (2021)", None, false, true));
                suite.check(
                    id,
                    json!({"removeFromCollection": expect["removeFromCollection"], "result": expect["result"]}),
                    json!({"removeFromCollection": r.succeeded, "result": if r.failed > 0 && !r.all_succeeded { "failed" } else { "handled" }}),
                );
            }
            _ => unreachable!(),
        }
    }
    suite.finish();
}

const WORKER_CASES: &[&str] = &["MNT-MAINTENANCE-0165", "MNT-MAINTENANCE-0173", "MNT-MAINTENANCE-0177"];

#[test]
fn mnt_collection_worker() {
    let Some(mut suite) = Suite::open("scryer-application::parity_maintenance::mnt_collection_worker") else { return };
    let cases: Vec<Value> = corpus(&format!("{DIR}/collection_worker.json"));
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !WORKER_CASES.contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let expect = &case["expect"];
        match id {
            // Due once added deleteAfterDays ago: the candidate's grace is that many days.
            "MNT-MAINTENANCE-0165" => {
                let days = given["collections"][0]["deleteAfterDays"].as_i64().unwrap();
                let cutoff = expect["dueCutoff"]["$now_offset_seconds"].as_i64().unwrap();
                let grace = seam!(suite, id, async {
                    let fx = Fixture::new(MediaFacet::Movie, "Parity Movie").await;
                    fx.add_file("Parity Movie/movie.mkv", &[]).await;
                    fx.arm_with_grace(Action::DeleteTitle, &[], days).await;
                    fx.candidates().await.first().map(|c| c.grace_seconds)
                });
                suite.check(id, json!({"due_after_seconds": -cutoff}), json!({"due_after_seconds": grace}));
            }
            "MNT-MAINTENANCE-0173" => {
                let handled_ids: Vec<&str> = expect["handled"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
                let rule_owned: Vec<&str> = given["media"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| m["includedByRule"] == true)
                    .filter_map(|m| m["mediaServerId"].as_str())
                    .collect();
                let (acted, reached) = seam!(suite, id, async {
                    let fx = Fixture::new(MediaFacet::Movie, "Parity Movie").await;
                    fx.add_file("Parity Movie/movie.mkv", &[]).await;
                    fx.arm(Action::DeleteTitle, &[]).await;
                    fx.make_rule_unknown().await;
                    let handled = fx.handle().await;
                    (!fx.title_exists().await, handled.reached && !fx.candidates().await.is_empty())
                });
                let mut expected: serde_json::Map<String, Value> =
                    rule_owned.iter().map(|m| (m.to_string(), json!(handled_ids.contains(m)))).collect();
                let mut actual: serde_json::Map<String, Value> = rule_owned.iter().map(|m| (m.to_string(), json!(acted))).collect();
                expected.insert("executorReached".to_string(), json!(true));
                actual.insert("executorReached".to_string(), json!(reached));
                suite.check(id, Value::Object(expected), Value::Object(actual));
            }
            "MNT-MAINTENANCE-0177" => {
                let (calls, failed) = seam!(suite, id, async {
                    let fx = Fixture::new(MediaFacet::Movie, "Parity Movie 1").await;
                    let first = fx.title_id().to_string();
                    let second = fx.add_title("Parity Movie 2").await;
                    fx.add_file_for(&first, "Parity Movie 1/movie.mkv", &[]).await;
                    fx.add_file_for(&second, "Parity Movie 2/movie.mkv", &[]).await;
                    fx.arm(Action::DeleteTitle, &[]).await;
                    fx.fail_reads_of(&first).await;
                    let handled = fx.handle().await;
                    let failed: Vec<&str> = fx
                        .candidates()
                        .await
                        .iter()
                        .filter(|c| c.state != "Succeeded")
                        .map(|c| if c.subject_id == first { "1" } else { "2" })
                        .collect();
                    (handled.executed + handled.held + handled.failed, failed.into_iter().map(str::to_string).collect::<Vec<_>>())
                });
                suite.check(
                    id,
                    json!({"handleCalls": expect["handleCalls"], "failed": expect["events"]["CollectionHandler_Failed"]}),
                    json!({"handleCalls": calls, "failed": failed}),
                );
            }
            _ => unreachable!(),
        }
    }
    suite.finish();
}
