//! Parity net, area `maintenance`, stream "priv_maintenance" (stage 8, private
//! entries; catalogue files `*-config.yaml`, corpus under `corpus/captured/`).
//! No captured value is written here; data is read at run time by JSON key.
//!
//! Suites:
//! - `mnt_maintenance_config`: MNT-MAINTENANCE-5001 (settings.json key
//!   `rules_handler_job_cron`), 5002 (key `collection_handler_job_cron`), both
//!   in `corpus/captured/maintainerr/config/settings.json`.
//! - `mnt_maintenance_retention`: MNT-MAINTENANCE-5024 (the collections.json
//!   row of type `movie`), 5028 (the row of type `episode`), key
//!   `keepLogsForMonths`.
//! - `prw_maintenance_retention`: PRW-MAINTENANCE-5001 (host.json key
//!   `historyCleanupDays`).
//! - `prw_maintenance_config`: PRW-MAINTENANCE-5002 (the row with `taskName`
//!   CleanUpHistory, key `interval`, minutes, in
//!   `corpus/captured/prowlarr/config/system-task.json`).
//!
//! Scryer under test: `scryer_application::JobKey::interval_seconds()`
//! (jobs/definitions.rs): `MaintenanceRuleEvaluation`,
//! `LifecycleActionHandling`, `Housekeeping`. No seam needed.
//!
//! Translation table, reference -> Scryer:
//!
//! | reference | Scryer |
//! |---|---|
//! | `rules_handler_job_cron` (global rule-group schedule) | job `MaintenanceRuleEvaluation` (one global job, no per-group cron) |
//! | `collection_handler_job_cron` | job `LifecycleActionHandling` |
//! | cron `M H * * *`, H = `*/N` or `0-23/N` (24 % N == 0), M in 0..59, other fields `*` | period N*3600 s |
//! | any other cron shape | no translation: recorded failed, naming the key only |
//! | Prowlarr task `CleanUpHistory` | job `Housekeeping` (prunes Scryer's history) |
//! | `interval` (minutes) | period_seconds = interval * 60 |
//!
//! Compared: `{period_seconds}`. Ignored: the cron phase (minute and hour-0
//! anchor; Maintainerr fires at fixed wall-clock times, Scryer runs on an
//! interval with a per-instance jitter by design), every other settings.json
//! key, the `name` key and the other rows of system-task.json.
//!
//! Period-only greens (5001, 5002): the catalogue behaviour also names the
//! wall-clock anchor of the cron. That part is not compared: Maintainerr's
//! job scheduling is not ported (D33), and RFC 137 (jobs/definitions.rs, the
//! two interval constants) adopts the period as a default with no
//! clock-parity requirement. The green says "same period", not "same fire
//! times". If the stage owner wants the anchor held to D29 instead, add an
//! `anchored` key (expected true, Scryer false): both turn red.
//!
//! Weak green (PRW-5002): `Housekeeping.interval_seconds()` is the advertised
//! schedule; the scheduler loop keeps its own duration literal
//! (acquisition/workflow/task_runner.rs, housekeeping interval), so a change
//! to the real timer alone would not be caught. The job choice is not a
//! harness decision: Housekeeping is the only scheduled job that prunes
//! history records (jobs/housekeeping.rs), so the cadence has one
//! counterpart. PRW-5001's retention is mapped below to the release-decision
//! retention; the release-attempt retention (90 days) is not its counterpart:
//! those rows feed the failed-release signatures a grab is checked against
//! and the source password lookup, which Prowlarr's history does not.
//!
//! History retention (P54 maintenance-16, remapped in P59). Prowlarr's history
//! is its indexer log: each query, RSS fetch and grab it served. Scryer's
//! counterpart of the query log is the release decisions a search records,
//! pruned after `RELEASE_DECISION_RETENTION_DAYS` (jobs/housekeeping.rs).
//! Not the general `history_retention_days` (settings/runtime/general.rs,
//! default 180): that prunes `history_events` (grabbed, imported, file
//! deleted, ... per title), which is Sonarr/Radarr's history, and those keep
//! it with no cleanup setting at all; at 30 days it would delete five months
//! of title history the user's apps still hold. A grab is in that title
//! history too, so Scryer keeps it as Sonarr/Radarr do, longer than
//! Prowlarr's copy. Prowlarr `historyCleanupDays` is days (0 keeps forever);
//! compared `{retention_days}` (`null` for forever) exactly. The release
//! decision retention has no forever setting, so a captured 0 would be red.
//!
//! Maintainerr `keepLogsForMonths` (5024, 5028; P59): Scryer's counterpart of
//! the collection logs is the maintenance evaluation runs and held action runs,
//! pruned by `MAINTENANCE_LOG_RETENTION_MONTHS` calendar months
//! (`maintenance_log_retention_days`, jobs/housekeeping.rs), apart from the
//! general retention. Compared: the month count, then for every day of
//! 2025..2028 Scryer's window equals the calendar months back with the day
//! clamped at a short month's end (Maintainerr `removeOldCollectionLogs`
//! clamps the day; its `setMonth` before `setDate` overflows on days 29..31,
//! which the clamp is meant to prevent, so the intent is the reference).
//!
//! Arr actions (P54 maintenance-5, maintenance-13), suite
//! `mnt_maintenance_arr_actions`, driven through the real maintenance executor
//! like `deletion.rs` (translation table there):
//! - 5012: the collection of type `movie` (`listExclusions` and `arrAction`
//!   read from collections.json; the case requires `arrAction` DELETE, 0):
//!   a movie DELETE removes the movie with its files and adds an import
//!   exclusion iff `listExclusions`, which the harness passes as the rule's
//!   `add_list_exclusion` (P59).
//! - 5017: the collection of type `episode` (`arrAction` DELETE): the episode's file is deleted, every
//!   episode sharing that file is unmonitored, the series and its other
//!   episodes are kept, the emptied file folder is not cleaned.
//! - 5026: the `episode` collection (`listExclusions` from collections.json):
//!   an episode DELETE adds no list exclusion, whatever the flag: Scryer adds
//!   one only on a title delete with `add_list_exclusion` (P59).
//! - 5003: `download_client_url` unset in settings.json: a movie DELETE
//!   leaves the download client and the submission store untouched. The case
//!   also requires that the delete ran, so a held run cannot pass.
//!
//! Unmapped (tests: []), with reasons:
//! - MNT-MAINTENANCE-5006..5011, 5014..5016 (rule groups, config/rules.json
//!   `rules[].ruleJson`): no expected answer. data/membership-*.json and
//!   data/cases/membership.json are empty, log rows carry no rule facts, no
//!   Plex corpus, Seerr requests carry no mediaAddedAt. Some rules use shapes
//!   outside the root operator table (BOOL custom value, NUMBER on DATE,
//!   Seerr media-added date). The D36 port decision is open.
//! - 5023, 5027 (collection tagInArr off): Scryer tags members only through an
//!   explicit `AddTags` action step (maintenance_rules/action_catalog.rs), so
//!   "no tag written" holds for any rule without that step; the check would
//!   be vacuous. Map when a captured collection has tagInArr on.
//! - 5013, 5018 (media-server collection visibility): concept absent; the
//!   media-server client layer is not ported (D33).
//! - 5004, 5005 (tag in external arr on exclude): Scryer exclusions are
//!   internal and write no tags.
//! - 5020 (exclusions summary): the captured count (key `count`) is empty, so
//!   any check is vacuous; needs seams once rows exist.
//! - 5019 (metadata provider preference): out of scope under D33.
//! - 5021 (overlay settings): concept absent, no overlay job.
//! - MNT-MAINTENANCE-6001..6011 (log patterns): counts of Maintainerr's own
//!   events, no facts a Scryer function can compute from.
//! - 5022, 5025 stay waived (D32).

use scryer_application::JobKey;
use scryer_domain::MediaFacet;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

/// `M H * * *` with H = `*/N` or `0-23/N`, 24 % N == 0 -> N*3600.
fn cron_period_seconds(cron: &str) -> Option<i64> {
    let f: Vec<&str> = cron.split_whitespace().collect();
    if f.len() != 5 || f[2..].iter().any(|x| *x != "*") {
        return None;
    }
    if f[0].parse::<u32>().ok()? >= 60 {
        return None;
    }
    let n: i64 = f[1]
        .strip_prefix("*/")
        .or_else(|| f[1].strip_prefix("0-23/"))?
        .parse()
        .ok()?;
    (1..=24).contains(&n).then_some(())?;
    (24 % n == 0).then_some(n * 3600)
}

#[test]
fn mnt_maintenance_config() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::mnt_maintenance_config")
    else {
        return;
    };
    let settings: Value = corpus("corpus/captured/maintainerr/config/settings.json");
    let rows = [
        ("MNT-MAINTENANCE-5001", "rules_handler_job_cron", JobKey::MaintenanceRuleEvaluation),
        ("MNT-MAINTENANCE-5002", "collection_handler_job_cron", JobKey::LifecycleActionHandling),
    ];
    for (id, key, job) in rows {
        if !suite.wants(id) {
            continue;
        }
        match settings[key].as_str().and_then(cron_period_seconds) {
            Some(p) => suite.check(
                id,
                json!({"period_seconds": p}),
                json!({"period_seconds": job.interval_seconds()}),
            ),
            None => suite.record(
                id,
                false,
                &format!("no translation for the cron at settings.json key {key}"),
            ),
        }
    }
    suite.finish();
}

#[test]
fn prw_maintenance_config() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::prw_maintenance_config")
    else {
        return;
    };
    let tasks: Vec<Value> = corpus("corpus/captured/prowlarr/config/system-task.json");
    let id = "PRW-MAINTENANCE-5002";
    if suite.wants(id) {
        let minutes = tasks
            .iter()
            .find(|r| r["taskName"] == "CleanUpHistory")
            .and_then(|r| r["interval"].as_i64());
        match minutes {
            Some(m) => suite.check(
                id,
                json!({"period_seconds": m * 60}),
                json!({"period_seconds": JobKey::Housekeeping.interval_seconds()}),
            ),
            None => suite.record(id, false, "no CleanUpHistory row"),
        }
    }
    suite.finish();
}

/// Scryer's search-log (release decision) retention in days.
fn scryer_retention_days() -> Option<i64> {
    Some(scryer_application::RELEASE_DECISION_RETENTION_DAYS)
}

/// The first start date of 2025..2028 where Scryer's maintenance log window
/// differs from `months` calendar months back (day clamped at a short month's
/// end), as `(date, scryer_days, calendar_days)`; `None` when they agree on
/// every day.
fn calendar_month_mismatch(months: u32) -> Option<(chrono::NaiveDate, i64, i64)> {
    use chrono::{Months, NaiveDate};
    let mut day = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2028, 12, 31).unwrap();
    while day <= end {
        let now = day.and_hms_opt(5, 45, 0).unwrap().and_utc();
        let calendar = (now - now.checked_sub_months(Months::new(months)).unwrap()).num_days();
        let scryer = scryer_application::maintenance_log_retention_days(now);
        if scryer != calendar {
            return Some((day, scryer, calendar));
        }
        day = day.succ_opt().unwrap();
    }
    None
}

#[test]
fn mnt_maintenance_retention() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::mnt_maintenance_retention")
    else {
        return;
    };
    let collections: Vec<Value> = corpus("corpus/captured/maintainerr/config/collections.json");
    for (id, kind) in [("MNT-MAINTENANCE-5024", "movie"), ("MNT-MAINTENANCE-5028", "episode")] {
        if !suite.wants(id) {
            continue;
        }
        let months = collections
            .iter()
            .find(|c| c["type"] == kind)
            .and_then(|c| c["keepLogsForMonths"].as_i64());
        match months {
            Some(m) if m > 0 => {
                let scryer_months = i64::from(scryer_application::MAINTENANCE_LOG_RETENTION_MONTHS);
                let detail = if scryer_months != m {
                    format!("keepLogsForMonths is {m}, Scryer keeps maintenance logs {scryer_months} months")
                } else if let Some((day, scryer, calendar)) = calendar_month_mismatch(m as u32) {
                    format!("on {day} {m} calendar months span {calendar} days, Scryer keeps {scryer}")
                } else {
                    String::new()
                };
                suite.record(id, detail.is_empty(), detail);
            }
            _ => suite.record(id, false, "no positive keepLogsForMonths on the collection row of this type"),
        }
    }
    suite.finish();
}

#[test]
fn prw_maintenance_retention() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::prw_maintenance_retention")
    else {
        return;
    };
    let host: Value = corpus("corpus/captured/prowlarr/config/host.json");
    let id = "PRW-MAINTENANCE-5001";
    if suite.wants(id) {
        match host["historyCleanupDays"].as_i64() {
            Some(d) => suite.check(
                id,
                json!({"retention_days": (d != 0).then_some(d)}),
                json!({"retention_days": scryer_retention_days()}),
            ),
            None => suite.record(id, false, "no historyCleanupDays in host.json"),
        }
    }
    suite.finish();
}

#[test]
fn mnt_maintenance_arr_actions() {
    use super::deletion::{Ep, Fault, Scenario, movie_delete_with_download_spy, run, run_episodes, run_title};
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::mnt_maintenance_arr_actions")
    else {
        return;
    };
    let collections: Vec<Value> = corpus("corpus/captured/maintainerr/config/collections.json");
    // The captured collection of a type, when its action is DELETE (arrAction 0).
    let delete_collection = |kind: &str| -> Result<Value, String> {
        let c = collections
            .iter()
            .find(|c| c["type"] == kind)
            .ok_or_else(|| format!("no captured collection of type {kind}"))?;
        if c["arrAction"].as_i64() != Some(0) {
            return Err(format!("the {kind} collection's arrAction is not DELETE (0)"));
        }
        Ok(c.clone())
    };
    let episode_scenario = || Scenario {
        season: Some(1),
        eps: vec![
            Ep { arr_id: 1, number: Some(1), file: Some(9), monitored: true, air: None },
            Ep { arr_id: 2, number: Some(2), file: Some(9), monitored: true, air: None },
            Ep { arr_id: 3, number: Some(3), file: Some(10), monitored: true, air: None },
        ],
        targets: vec![1],
        unmonitor_fails: vec![],
        delete_fails: vec![],
        fault: Fault::None,
    };

    let id = "MNT-MAINTENANCE-5012";
    if suite.wants(id) {
        match delete_collection("movie") {
            Err(e) => suite.record(id, false, e),
            Ok(c) => match run(run_title(MediaFacet::Movie, false, c["listExclusions"] == true)) {
                Ok(r) => suite.check(
                    id,
                    json!({"deleted": true, "addImportExclusion": c["listExclusions"]}),
                    json!({"deleted": r.title_gone && r.file_gone, "addImportExclusion": r.exclusions > 0}),
                ),
                Err(e) => suite.record(id, false, format!("SEAM: {e}")),
            },
        }
    }
    let id = "MNT-MAINTENANCE-5017";
    if suite.wants(id) {
        match delete_collection("episode") {
            Err(e) => suite.record(id, false, e),
            Ok(_) => match run(run_episodes(&episode_scenario())) {
                Ok(o) => suite.check(
                    id,
                    json!({"deletedFiles": [9], "unmonitored": [1, 2], "seriesKept": true, "otherEpisodesKept": true, "folderCleaned": false}),
                    json!({"deletedFiles": o.deleted_files, "unmonitored": o.unmonitored, "seriesKept": !o.title_gone,
                           "otherEpisodesKept": o.title_kept_with_siblings && !o.deleted_files.contains(&10), "folderCleaned": !o.folder_kept}),
                ),
                Err(e) => suite.record(id, false, format!("SEAM: {e}")),
            },
        }
    }
    let id = "MNT-MAINTENANCE-5026";
    if suite.wants(id) {
        match delete_collection("episode") {
            Err(e) => suite.record(id, false, e),
            Ok(c) => match run(run_episodes(&episode_scenario())) {
                Ok(o) => suite.check(
                    id,
                    json!({"listExclusionsFlag": c["listExclusions"], "deleted": true, "addImportExclusion": false}),
                    json!({"listExclusionsFlag": c["listExclusions"], "deleted": o.deleted_files.contains(&9), "addImportExclusion": o.exclusions > 0}),
                ),
                Err(e) => suite.record(id, false, format!("SEAM: {e}")),
            },
        }
    }
    let id = "MNT-MAINTENANCE-5003";
    if suite.wants(id) {
        let settings: Value = corpus("corpus/captured/maintainerr/config/settings.json");
        if settings["download_client_url"].as_str().is_none_or(str::is_empty) {
            match movie_delete_with_download_spy() {
                Ok((deleted, untouched)) => suite.check(
                    id,
                    json!({"deleted": true, "downloadClientCalls": 0}),
                    json!({"deleted": deleted, "downloadClientCalls": if untouched { 0 } else { 1 }}),
                ),
                Err(e) => suite.record(id, false, format!("SEAM: {e}")),
            }
        } else {
            suite.record(id, false, "download_client_url is set in settings.json; the case describes it unset");
        }
    }
    suite.finish();
}
