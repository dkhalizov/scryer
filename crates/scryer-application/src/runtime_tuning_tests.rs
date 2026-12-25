use super::*;
use std::path::Path;

fn no_environment(_: &str) -> Option<String> {
    None
}

fn saved(key: &str, value: i64) -> SavedTuning {
    SavedTuning::from([(key.to_string(), value)])
}

fn entry(settings: &RuntimeTuningSettings, key: &str) -> RuntimeTuningEntry {
    settings
        .entries
        .iter()
        .find(|entry| entry.key == key)
        .unwrap_or_else(|| panic!("no entry {key}"))
        .clone()
}

fn running(saved: &SavedTuning, raw: Option<&str>, key: &str) -> (i64, ConfigValueSource) {
    let entry = entry(
        &describe(saved, saved, |_| raw.map(str::to_string), false),
        key,
    );
    (entry.running_value, entry.source)
}

#[test]
fn environment_beats_saved_beats_default() {
    use ConfigValueSource::{Default, Environment, Settings};
    let key = "rss_interval_seconds";
    let nothing = SavedTuning::new();
    let hourly = saved(key, 3_600);
    assert_eq!(running(&nothing, None, key), (900, Default));
    assert_eq!(running(&hourly, None, key), (3_600, Settings));
    assert_eq!(running(&hourly, Some("1200"), key), (1_200, Environment));
    for ignored in ["", " ", "0", "-5", "soon"] {
        assert_eq!(running(&hourly, Some(ignored), key), (3_600, Settings));
    }
    // Outside the saved range counts as not saved.
    assert_eq!(running(&saved(key, 60), None, key), (900, Default));
}

/// The page must show the value the reader really uses.
#[test]
fn environment_values_follow_the_reader() {
    for (key, raw, expected) in [
        ("download_queue_poll_interval_seconds", "1", Some(1)),
        ("rss_interval_seconds", "1", Some(5)),
        ("rss_page_budget", "70", Some(70)),
        ("file_transfer_workers_per_volume", "99", Some(8)),
        ("import_fast_workers_per_client", "99", Some(4)),
        ("import_stall_timeout_seconds", "60", None),
        ("import_stall_timeout_seconds", "999999", Some(86_400)),
        ("background_library_refresh", " OFF ", Some(0)),
        ("background_library_refresh", "yes", Some(1)),
        ("background_library_refresh", "", None),
        ("postgres_max_connections", "500", Some(128)),
        ("metrics", "TRUE", Some(1)),
        ("metrics", "on", None),
    ] {
        let row = find(key).expect("known key");
        assert_eq!(row.parse_environment(raw), expected, "{key}={raw}");
    }
}

#[test]
fn a_legacy_variable_locks_the_key_and_is_the_one_named() {
    let key = "file_transfer_workers_per_volume";
    let legacy = "SCRYER_IMPORT_COPY_WORKERS_PER_VOLUME";
    let environment = |name: &str| (name == legacy).then(|| "3".to_string());
    let nothing = SavedTuning::new();
    let settings = describe(&nothing, &nothing, environment, false);
    let row = entry(&settings, key);
    assert_eq!(row.environment_variable, Some(legacy));
    assert_eq!(row.running_value, 3);
    let refused = apply_changes(nothing, vec![(key.to_string(), Some(2))], environment)
        .expect_err("a locked key must be refused");
    assert_eq!(
        refused.validation_reason(),
        Some(reasons::KEY_ENVIRONMENT_LOCKED)
    );
}

#[test]
fn restart_is_required_only_when_a_restart_changes_a_value() {
    let key = "rss_page_budget";
    let nothing = SavedTuning::new();
    let twenty = saved(key, 20);
    let required = |now: &SavedTuning, start: &SavedTuning, raw: Option<&str>| {
        describe(now, start, |_| raw.map(str::to_string), false).restart_required
    };
    assert!(!required(&nothing, &nothing, None));
    assert!(required(&twenty, &nothing, None));
    assert!(required(&nothing, &twenty, None));
    assert!(!required(&twenty, &twenty, None));
    assert!(!required(&saved(key, 10), &nothing, None));
    assert!(!required(&twenty, &nothing, Some("30")));
}

#[test]
fn refused_changes_name_their_reason() {
    for (key, value, reason) in [
        ("no_such_key", Some(1), reasons::KEY_UNKNOWN),
        ("metrics", Some(1), reasons::KEY_READ_ONLY),
        ("rss_page_budget", Some(0), reasons::VALUE_OUT_OF_RANGE),
        ("rss_page_budget", Some(51), reasons::VALUE_OUT_OF_RANGE),
        (
            "background_library_refresh",
            Some(2),
            reasons::VALUE_OUT_OF_RANGE,
        ),
    ] {
        let changes = vec![
            ("rss_indexer_concurrency".to_string(), Some(5)),
            (key.to_string(), value),
        ];
        let refused = apply_changes(SavedTuning::new(), changes, no_environment)
            .expect_err("the change must be refused");
        assert_eq!(refused.validation_reason(), Some(reason), "{key}");
        assert!(
            refused
                .refusal_facts()
                .contains(&RefusalFact::new(reasons::SETTING_KEY_FACT, key)),
            "{key}"
        );
    }
}

#[test]
fn null_puts_a_setting_back_to_its_default() {
    let changes = vec![
        ("rss_page_budget".to_string(), None),
        ("rss_indexer_concurrency".to_string(), Some(5)),
    ];
    assert_eq!(
        apply_changes(saved("rss_page_budget", 20), changes, no_environment).expect("valid"),
        saved("rss_indexer_concurrency", 5)
    );
}

#[test]
fn restart_is_refused_outside_kubernetes() {
    assert!(!runs_in_kubernetes(None));
    assert!(!runs_in_kubernetes(Some(" ")));
    assert_eq!(runs_in_kubernetes(Some("10.0.0.1")), cfg!(unix));
    let refused = check_restart_supported(false).expect_err("nothing would start it again");
    assert_eq!(
        refused.validation_reason(),
        Some(reasons::RESTART_UNSUPPORTED)
    );
}

#[test]
fn installed_values_replace_the_defaults_at_the_readers() {
    install_saved(SavedTuning::from([
        ("rss_interval_seconds".to_string(), 1_200),
        ("list_sync_interval_seconds".to_string(), 300),
        ("library_refresh_interval_seconds".to_string(), 10_800),
        ("release_attempt_retention_days".to_string(), 0),
        ("file_transfer_workers_per_volume".to_string(), 3),
        ("download_queue_poll_interval_seconds".to_string(), 30),
    ]));
    assert_eq!(
        crate::location::transfer::CopyCoordinator::shared().capacity(),
        3
    );
    assert_eq!(
        crate::DownloadQueuePollerOptions::default()
            .interval
            .as_secs(),
        30
    );
    let seconds = |raw| crate::parse_rss_target_interval(raw).as_secs();
    assert_eq!(seconds(None), 1_200);
    assert_eq!(seconds(Some("soon")), 1_200);
    assert_eq!(seconds(Some("700")), 700);
    assert_eq!(saved_or("release_attempt_retention_days", 90), 90);

    let lists = crate::JobDefinition::from_key(crate::JobKey::ListSync, None).schedule;
    assert_eq!(lists.interval_seconds, Some(300));
    assert_eq!(lists.description, "Every 5 minutes");
    let refresh =
        crate::JobDefinition::from_key(crate::JobKey::BackgroundLibraryRefreshSeries, None)
            .schedule;
    assert_eq!(refresh.interval_seconds, Some(10_800));
    assert_eq!(refresh.description, "Every 3 hours");
}

fn collect_sources(directory: &Path, sources: &mut String) {
    for item in std::fs::read_dir(directory).expect("readable source folder") {
        let path = item.expect("readable source entry").path();
        if path.is_dir() {
            collect_sources(&path, sources);
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && !path.ends_with("runtime_tuning_tests.rs")
        {
            let text = std::fs::read_to_string(&path).expect("readable source file");
            if text.contains("saved_or(") {
                sources.extend(text.split_whitespace());
            }
        }
    }
}

#[test]
fn every_editable_setting_has_a_reader() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut sources = String::new();
    for item in std::fs::read_dir(crates).expect("readable crates folder") {
        let src = item.expect("readable crate entry").path().join("src");
        if src.is_dir() {
            collect_sources(&src, &mut sources);
        }
    }
    for row in TABLE.iter().filter(|row| row.editable) {
        assert!(
            sources.contains(&format!("saved_or(\"{}\",", row.key)),
            "nothing reads {}",
            row.key
        );
    }
}
