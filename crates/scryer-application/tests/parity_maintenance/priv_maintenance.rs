//! Parity net, area `maintenance`, stream "priv_maintenance" (stage 8, private
//! entries; catalogue files `*-config.yaml`, corpus under `corpus/captured/`).
//! No captured value is written here; data is read at run time by JSON key.
//!
//! Suites:
//! - `mnt_maintenance_config`: MNT-MAINTENANCE-5001 (settings.json key
//!   `rules_handler_job_cron`), 5002 (key `collection_handler_job_cron`), both
//!   in `corpus/captured/maintainerr/config/settings.json`.
//! - `mnt_maintenance_retention`: MNT-MAINTENANCE-5024 (collections.json row
//!   id 1), 5028 (row id 3), key `keepLogsForMonths`.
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
//! counterpart. PRW-5001's
//! retention has several (general `history_retention_days`, the fixed
//! release-decision and release-attempt retentions), hence unmapped.
//!
//! History retention (P54 maintenance-16). Scryer counterpart: the general
//! setting `history_retention_days` (settings/runtime/general.rs, default 180)
//! that the Housekeeping job prunes history, domain events, terminal imports,
//! maintenance evaluation runs and held action runs by
//! (jobs/housekeeping.rs `keep_history_forever` / `history_retention_days`);
//! read through `AppUseCase::get_general_settings` on the P53 `bootstrap` app
//! (no stored value, so the default). Prowlarr `historyCleanupDays` is days
//! (0 keeps forever -> Scryer `keep_history_forever`); Maintainerr
//! `keepLogsForMonths` is months, compared as 30-day months (the calendar month
//! varies 28 to 31 days; the approximation is this harness's, the comparison
//! is on whole days). Compared: `{retention_days}` (`null` for forever).
//!
//! Arr actions (P54 maintenance-5, maintenance-13), suite
//! `mnt_maintenance_arr_actions`, driven through the real maintenance executor
//! like `deletion.rs` (translation table there):
//! - 5012: collection id 1 (movie, `listExclusions` read from collections.json):
//!   a movie DELETE removes the movie with its files and adds an import
//!   exclusion iff `listExclusions`. Scryer's maintenance deletion adds no list
//!   exclusion (known D29 gap, maintenance_rules/scoped_deletion.rs), so with
//!   `listExclusions` true this is expected red.
//! - 5017: collection id 3 (episode): the episode's file is deleted, every
//!   episode sharing that file is unmonitored, the series and its other
//!   episodes are kept, the emptied file folder is not cleaned.
//! - 5026: collection id 3 (`listExclusions` from collections.json): an
//!   episode DELETE adds no list exclusion, whatever the flag.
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

/// Scryer's default history retention in days (`None` = kept forever).
fn scryer_retention_days() -> Option<i64> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let general = rt.block_on(async {
        let (app, user) = scryer_application::parity_support::bootstrap();
        app.get_general_settings(&user).await.expect("general settings")
    });
    (!general.keep_history_forever).then_some(i64::from(general.history_retention_days))
}

#[test]
fn mnt_maintenance_retention() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::mnt_maintenance_retention")
    else {
        return;
    };
    let collections: Vec<Value> = corpus("corpus/captured/maintainerr/config/collections.json");
    for (id, collection_id) in [("MNT-MAINTENANCE-5024", 1), ("MNT-MAINTENANCE-5028", 3)] {
        if !suite.wants(id) {
            continue;
        }
        let months = collections
            .iter()
            .find(|c| c["id"] == collection_id)
            .and_then(|c| c["keepLogsForMonths"].as_i64());
        match months {
            Some(m) => suite.check(
                id,
                json!({"retention_days": (m != 0).then_some(m * 30)}),
                json!({"retention_days": scryer_retention_days()}),
            ),
            None => suite.record(id, false, "no keepLogsForMonths on the collection row"),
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
    let Some(mut suite) =
        Suite::open("scryer-application::parity_maintenance::mnt_maintenance_arr_actions")
    else {
        return;
    };
    let collections: Vec<Value> = corpus("corpus/captured/maintainerr/config/collections.json");
    let collection = |id: i64| collections.iter().find(|c| c["id"] == id).cloned().unwrap_or(Value::Null);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _ = &rt;

    let id = "MNT-MAINTENANCE-5012";
    if suite.wants(id) {
        let c = collection(1);
        let run = rt.block_on(super::deletion::run_title(MediaFacet::Movie, false));
        suite.check(
            id,
            json!({"deleted": true, "addImportExclusion": c["listExclusions"]}),
            json!({"deleted": run.title_gone && run.file_gone, "addImportExclusion": run.exclusions > 0}),
        );
    }

    let c3 = collection(3);
    let episode_scenario = || super::deletion::Scenario {
        season: Some(1),
        eps: vec![
            super::deletion::Ep { arr_id: 1, number: Some(1), file: Some(9), monitored: true, air: None },
            super::deletion::Ep { arr_id: 2, number: Some(2), file: Some(9), monitored: true, air: None },
            super::deletion::Ep { arr_id: 3, number: Some(3), file: Some(10), monitored: true, air: None },
        ],
        targets: vec![1],
        unmonitor_fails: vec![],
        delete_fails: vec![],
        fault: super::deletion::Fault::None,
    };
    let id = "MNT-MAINTENANCE-5017";
    if suite.wants(id) {
        let o = rt.block_on(super::deletion::run_episodes(&episode_scenario()));
        suite.check(
            id,
            json!({"deletedFiles": [9], "unmonitored": [1, 2], "seriesKept": true, "otherEpisodesKept": true, "folderCleaned": false}),
            json!({"deletedFiles": o.deleted_files, "unmonitored": o.unmonitored, "seriesKept": !o.title_gone,
                   "otherEpisodesKept": o.title_kept_with_siblings && !o.deleted_files.contains(&10), "folderCleaned": !o.folder_kept}),
        );
    }
    let id = "MNT-MAINTENANCE-5026";
    if suite.wants(id) {
        let o = rt.block_on(super::deletion::run_episodes(&episode_scenario()));
        suite.check(
            id,
            json!({"deleted": true, "addImportExclusion": false}),
            json!({"deleted": o.deleted_files.contains(&9), "addImportExclusion": o.exclusions > 0}),
        );
        let _ = &c3;
    }

    let id = "MNT-MAINTENANCE-5003";
    if suite.wants(id) {
        let settings: Value = corpus("corpus/captured/maintainerr/config/settings.json");
        let unset = settings["download_client_url"].as_str().is_none_or(str::is_empty);
        if unset {
            let (deleted, untouched) = super::deletion::movie_delete_with_download_spy();
            suite.check(
                id,
                json!({"deleted": true, "downloadClientCalls": 0}),
                json!({"deleted": deleted, "downloadClientCalls": if untouched { 0 } else { 1 }}),
            );
        } else {
            suite.record(id, false, "download_client_url is set in settings.json; the case describes it unset");
        }
    }
    suite.finish();
}
