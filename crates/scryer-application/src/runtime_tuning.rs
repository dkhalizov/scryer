//! fork (P133): the operational settings of the System > k3s page.
//!
//! One table, one stored JSON setting. A value comes from its environment
//! variable when that is set and valid, else from the saved map, else from the
//! default. The saved map is read once at startup, so a change applies after a
//! restart. To add a setting: one row in [`TABLE`] and one [`saved_or`] call at
//! its reader.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::error_reasons::runtime_tuning as reasons;
use crate::public_url::ConfigValueSource;
use crate::{AppError, AppResult, RefusalFact};

/// The one stored setting: a JSON object of setting key to whole number.
pub const RUNTIME_TUNING_KEY: &str = "service.runtime_tuning";

/// Saved values by setting key; a switch is 0 or 1.
pub type SavedTuning = BTreeMap<String, i64>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeTuningKind {
    Number,
    Boolean,
}

struct Tuning {
    key: &'static str,
    /// The variables that set it, the first one set wins.
    env: &'static [&'static str],
    kind: RuntimeTuningKind,
    editable: bool,
    default: i64,
    minimum: i64,
    maximum: i64,
    /// The reader ignores a smaller environment value.
    env_from: i64,
    /// The reader moves an accepted environment value into this range, which
    /// can be wider than the saved range.
    env_clamp: (i64, i64),
}

const fn number(
    key: &'static str,
    env: &'static [&'static str],
    default: i64,
    minimum: i64,
    maximum: i64,
) -> Tuning {
    Tuning {
        key,
        env,
        kind: RuntimeTuningKind::Number,
        editable: true,
        default,
        minimum,
        maximum,
        env_from: 1,
        env_clamp: (1, i64::MAX),
    }
}

const fn switch(key: &'static str, env: &'static [&'static str], default: i64) -> Tuning {
    Tuning {
        kind: RuntimeTuningKind::Boolean,
        ..number(key, env, default, 0, 1)
    }
}

static TABLE: &[Tuning] = &[
    number("list_sync_interval_seconds", &[], 900, 300, 86_400),
    number(
        "download_queue_poll_interval_seconds",
        &["SCRYER_DOWNLOAD_QUEUE_POLL_INTERVAL_SECS"],
        10,
        2,
        300,
    ),
    Tuning {
        env_clamp: (5, i64::MAX),
        ..number(
            "rss_interval_seconds",
            &["SCRYER_RSS_TARGET_INTERVAL_SECS"],
            900,
            600,
            86_400,
        )
    },
    number(
        "rss_indexer_concurrency",
        &["SCRYER_RSS_INDEXER_CONCURRENCY"],
        15,
        1,
        50,
    ),
    number(
        "rss_page_budget",
        &["SCRYER_RSS_POLL_PAGE_BUDGET"],
        10,
        1,
        50,
    ),
    Tuning {
        env_clamp: (1, 8),
        ..number(
            "file_transfer_workers_per_volume",
            &[
                "SCRYER_FILE_TRANSFER_WORKERS_PER_VOLUME",
                "SCRYER_IMPORT_COPY_WORKERS_PER_VOLUME",
            ],
            2,
            1,
            8,
        )
    },
    Tuning {
        env_clamp: (1, 4),
        ..number(
            "import_fast_workers_per_client",
            &["SCRYER_IMPORT_FAST_WORKERS_PER_CLIENT"],
            1,
            1,
            4,
        )
    },
    Tuning {
        env_from: 300,
        env_clamp: (300, 86_400),
        ..number(
            "import_stall_timeout_seconds",
            &["SCRYER_IMPORT_FILE_STALL_TIMEOUT_SECONDS"],
            1_800,
            300,
            86_400,
        )
    },
    number(
        "download_client_feedback_timeout_seconds",
        &["SCRYER_DOWNLOAD_CLIENT_FEEDBACK_TIMEOUT_SECS"],
        300,
        30,
        1_800,
    ),
    number(
        "indexer_plugin_memory_mib",
        &["SCRYER_INDEXER_PLUGIN_MEMORY_MAX_MIB"],
        128,
        64,
        1_024,
    ),
    switch(
        "background_library_refresh",
        &["SCRYER_BACKGROUND_LIBRARY_REFRESH"],
        1,
    ),
    number(
        "library_refresh_interval_seconds",
        &[],
        7_200,
        3_600,
        604_800,
    ),
    number("release_decision_retention_days", &[], 30, 1, 3_650),
    number("release_attempt_retention_days", &[], 90, 1, 3_650),
    number("finished_workflow_retention_days", &[], 7, 1, 3_650),
    number("failed_workflow_retention_days", &[], 30, 1, 3_650),
    number("indexer_error_retention_days", &[], 30, 1, 3_650),
    Tuning {
        editable: false,
        ..switch(
            "background_acquisition",
            &["SCRYER_BACKGROUND_ACQUISITION"],
            1,
        )
    },
    Tuning {
        editable: false,
        env_clamp: (1, 128),
        ..number(
            "postgres_max_connections",
            &["SCRYER_POSTGRES_MAX_CONNECTIONS"],
            16,
            1,
            128,
        )
    },
    Tuning {
        editable: false,
        ..switch("metrics", &["SCRYER_METRICS"], 0)
    },
];

fn find(key: &str) -> Option<&'static Tuning> {
    TABLE.iter().find(|row| row.key == key)
}

impl Tuning {
    /// What the reader makes of an environment value; `None` when it ignores it.
    fn parse_environment(&self, raw: &str) -> Option<i64> {
        let raw = raw.trim().to_ascii_lowercase();
        match self.kind {
            RuntimeTuningKind::Number => raw
                .parse::<i64>()
                .ok()
                .filter(|value| *value >= self.env_from)
                .map(|value| value.clamp(self.env_clamp.0, self.env_clamp.1)),
            RuntimeTuningKind::Boolean => match raw.as_str() {
                "1" | "true" => Some(1),
                // A switch that is off by default (metrics) takes only the two above.
                "yes" | "on" if self.default == 1 => Some(1),
                "0" | "false" | "no" | "off" => Some(0),
                _ => None,
            },
        }
    }

    /// The first variable that is set, and the value the reader takes from it.
    fn environment(
        &self,
        environment: &impl Fn(&str) -> Option<String>,
    ) -> (Option<&'static str>, Option<i64>) {
        match self
            .env
            .iter()
            .find_map(|name| environment(name).map(|raw| (*name, raw)))
        {
            Some((name, raw)) => (Some(name), self.parse_environment(&raw)),
            None => (self.env.first().copied(), None),
        }
    }

    /// The saved value, unless it is outside the allowed range.
    fn saved(&self, saved: &SavedTuning) -> Option<i64> {
        saved
            .get(self.key)
            .copied()
            .filter(|value| self.editable && (self.minimum..=self.maximum).contains(value))
    }

    fn resolve(&self, environment: Option<i64>, saved: Option<i64>) -> (i64, ConfigValueSource) {
        if let Some(value) = environment {
            (value, ConfigValueSource::Environment)
        } else if let Some(value) = saved {
            (value, ConfigValueSource::Settings)
        } else {
            (self.default, ConfigValueSource::Default)
        }
    }
}

static SAVED: OnceLock<SavedTuning> = OnceLock::new();

/// Sets the saved values this process runs with. Startup calls it once, right
/// after the database opens: most readers cache their value on first use.
pub fn install_saved(saved: SavedTuning) {
    let _ = SAVED.set(saved);
}

/// The saved value of `key`, or `default` when nothing valid was saved.
pub fn saved_or(key: &str, default: i64) -> i64 {
    let row = find(key);
    debug_assert_eq!(
        row.map(|row| row.default),
        Some(default),
        "the default of {key} differs from the table"
    );
    row.zip(SAVED.get())
        .and_then(|(row, saved)| row.saved(saved))
        .unwrap_or(default)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeTuningEntry {
    pub key: &'static str,
    /// The variable that is set, else the one that would set it.
    pub environment_variable: Option<&'static str>,
    pub kind: RuntimeTuningKind,
    pub editable: bool,
    pub source: ConfigValueSource,
    pub running_value: i64,
    pub saved_value: Option<i64>,
    pub default_value: i64,
    pub minimum: i64,
    pub maximum: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeTuningSettings {
    pub restart_supported: bool,
    pub restart_required: bool,
    pub entries: Vec<RuntimeTuningEntry>,
}

/// Every setting as this process runs it, beside what is saved now.
pub(crate) fn settings_from(saved_now: &SavedTuning) -> RuntimeTuningSettings {
    static NOTHING_SAVED: SavedTuning = SavedTuning::new();
    describe(
        saved_now,
        SAVED.get().unwrap_or(&NOTHING_SAVED),
        process_environment,
        restart_supported(),
    )
}

pub(crate) fn process_environment(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn describe(
    saved_now: &SavedTuning,
    saved_at_start: &SavedTuning,
    environment: impl Fn(&str) -> Option<String>,
    restart_supported: bool,
) -> RuntimeTuningSettings {
    let mut restart_required = false;
    let entries = TABLE
        .iter()
        .map(|row| {
            let (environment_variable, from_environment) = row.environment(&environment);
            let saved_value = row.saved(saved_now);
            let (running_value, source) = row.resolve(from_environment, row.saved(saved_at_start));
            restart_required |= row.resolve(from_environment, saved_value).0 != running_value;
            RuntimeTuningEntry {
                key: row.key,
                environment_variable,
                kind: row.kind,
                editable: row.editable,
                source,
                running_value,
                saved_value,
                default_value: row.default,
                minimum: row.minimum,
                maximum: row.maximum,
            }
        })
        .collect();
    RuntimeTuningSettings {
        restart_supported,
        restart_required,
        entries,
    }
}

/// `saved` with `changes` applied; `None` puts a setting back to its default.
/// One refused change refuses them all.
pub(crate) fn apply_changes(
    mut saved: SavedTuning,
    changes: Vec<(String, Option<i64>)>,
    environment: impl Fn(&str) -> Option<String>,
) -> AppResult<SavedTuning> {
    for (key, value) in changes {
        let refuse = |reason, message: String, mut facts: Vec<RefusalFact>| {
            facts.push(RefusalFact::new(reasons::SETTING_KEY_FACT, key.clone()));
            AppError::validation_refused_with_facts(reason, message, facts)
        };
        let Some(row) = find(&key) else {
            return Err(refuse(
                reasons::KEY_UNKNOWN,
                format!("there is no runtime setting named {key}"),
                Vec::new(),
            ));
        };
        if !row.editable {
            return Err(refuse(
                reasons::KEY_READ_ONLY,
                format!("{key} is set by the deployment and cannot be changed here"),
                Vec::new(),
            ));
        }
        if let (Some(name), Some(_)) = row.environment(&environment) {
            return Err(refuse(
                reasons::KEY_ENVIRONMENT_LOCKED,
                format!("{key} is set by {name} and cannot be changed here"),
                vec![RefusalFact::new(reasons::ENVIRONMENT_VARIABLE_FACT, name)],
            ));
        }
        match value {
            None => {
                saved.remove(&key);
            }
            Some(value) if (row.minimum..=row.maximum).contains(&value) => {
                saved.insert(key, value);
            }
            Some(_) => {
                return Err(refuse(
                    reasons::VALUE_OUT_OF_RANGE,
                    format!("{key} must be from {} to {}", row.minimum, row.maximum),
                    vec![
                        RefusalFact::new(reasons::MINIMUM_FACT, row.minimum.to_string()),
                        RefusalFact::new(reasons::MAXIMUM_FACT, row.maximum.to_string()),
                    ],
                ));
            }
        }
    }
    Ok(saved)
}

fn runs_in_kubernetes(service_host: Option<&str>) -> bool {
    cfg!(unix) && service_host.is_some_and(|host| !host.trim().is_empty())
}

/// Whether something starts this process again after it exits. Only Kubernetes
/// is known to.
fn restart_supported() -> bool {
    runs_in_kubernetes(process_environment("KUBERNETES_SERVICE_HOST").as_deref())
}

fn check_restart_supported(supported: bool) -> AppResult<()> {
    if supported {
        return Ok(());
    }
    Err(AppError::validation_refused(
        reasons::RESTART_UNSUPPORTED,
        "Scryer does not run in Kubernetes, so nothing would start it again; restart it the way it was started",
    ))
}

/// Ends this process with the normal graceful shutdown; Kubernetes starts it
/// again.
pub(crate) fn restart_process() -> AppResult<()> {
    check_restart_supported(restart_supported())?;
    tracing::info!("restarting to apply the saved runtime settings");
    // SAFETY: sends a signal to this process only, with no memory involved.
    #[cfg(unix)]
    unsafe {
        libc::kill(libc::getpid(), libc::SIGTERM);
    }
    Ok(())
}

#[cfg(test)]
#[path = "runtime_tuning_tests.rs"]
mod tests;
