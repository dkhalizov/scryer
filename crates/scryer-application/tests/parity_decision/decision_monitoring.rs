//! Parity net, stream `decision_monitoring`: the grab decisions that need the
//! whole app (P116).
//!
//! Suites (nextest names `decision_monitoring::<fn>`):
//!
//! - `son_decision_monitoring`: SON-DECISION-0057, 0058 (BlockedIndexer),
//!   0102..0104, 0108..0112 (MonitoredEpisode; the EpisodeSet and pack cases
//!   0105..0107, 0113 are in `decision_context`).
//! - `rad_decision_monitoring`: RAD-DECISION-0021, 0022 (BlockedIndexer),
//!   0073..0076 (MonitoredMovie).
//!
//! The private config entries on monitoring (RAD-DECISION-5041,
//! SON-DECISION-5018) are in `priv_decision` on the same fixture.
//!
//! # Scryer functions under test
//!
//! `parity_support::decision` (`src/lib_tests/parity_decision.rs`), an app on
//! in-memory repositories whose indexer offers one release that fits the library:
//!
//! - `rss_grabs`: `run_scheduled_rss_sync`, grabbed or not.
//! - `operator_search_grabs`: `queue_best_release` for the movie or episode.
//! - `wanted_search_targets`: `trigger_title_wanted_search`, the scopes queued.
//! - `delayed_release`: `run_scheduled_rss_sync`, which takes the releases that
//!   wait, over one release whose delay ran out.
//!
//! # Translation table (reference term -> Scryer term)
//!
//! | Reference | Scryer |
//! |---|---|
//! | `series.monitored` / `movie.monitored` | the title's flag |
//! | `episodes[].monitored` | each episode's flag; the season is monitored |
//! | no `search_criteria`, `search.kind` rss | `rss_grabs` |
//! | `user_invoked` true, a single-episode search without `monitored_episodes_only` | `operator_search_grabs` |
//! | a season search, any search with `monitored_episodes_only` true | the wanted search: accepted = at least one scope queued. Scryer has no per-season wanted search and applies the flag when it derives targets, before any query |
//! | `blocked_indexers` with an entry for the release's indexer | that indexer's failure backoff, one hour ahead (the reference mocks the blocked list, so its time of "now" is not compared) |
//! | rejection type Temporary, `permanent` false | the refused release is kept and judged again |
//! | rejection type Permanent, `permanent` true | the refused release is expired |
//!
//! BlockedIndexer uses a movie in both apps: the check reads the release's
//! indexer and nothing of the title.

use scryer_application::parity_support::decision::{
    Delayed, Library, delayed_release, operator_search_grabs, rss_grabs, wanted_search_targets,
};
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

const SON: &[&str] = &[
    "SON-DECISION-0057",
    "SON-DECISION-0058",
    "SON-DECISION-0102",
    "SON-DECISION-0103",
    "SON-DECISION-0104",
    "SON-DECISION-0108",
    "SON-DECISION-0109",
    "SON-DECISION-0110",
    "SON-DECISION-0111",
    "SON-DECISION-0112",
];
const RAD: &[&str] = &[
    "RAD-DECISION-0021",
    "RAD-DECISION-0022",
    "RAD-DECISION-0073",
    "RAD-DECISION-0074",
    "RAD-DECISION-0075",
    "RAD-DECISION-0076",
];

#[tokio::test]
async fn son_decision_monitoring() {
    let name = "scryer-application::parity_decision::son_decision_monitoring";
    let Some(mut suite) = Suite::open(name) else {
        return;
    };
    for case in cases(
        "corpus/reference/sonarr/decision/",
        &[
            "BlockedIndexerSpecificationFixture.json",
            "MonitoredEpisodeSpecificationFixture.json",
        ],
    ) {
        let id = case["id"].as_str().unwrap();
        if !SON.contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let actual = if given["blocked_indexers"].is_array() {
            match blocked_indexer(given).await {
                Delayed::Grabbed => super::accepted(true),
                held => json!({ "accepted": false, "permanent": held == Delayed::Dropped }),
            }
        } else if let Some(subjects) = given["subjects"].as_array() {
            let mut each = Vec::new();
            for subject in subjects {
                each.push(series_case(given, &subject["episodes"]).await);
            }
            json!({ "accepted_each": each })
        } else {
            super::accepted(series_case(given, &given["episodes"]).await)
        };
        suite.check(id, case["expect"].clone(), actual);
    }
    suite.finish();
}

#[tokio::test]
async fn rad_decision_monitoring() {
    let name = "scryer-application::parity_decision::rad_decision_monitoring";
    let Some(mut suite) = Suite::open(name) else {
        return;
    };
    for case in cases(
        "corpus/reference/radarr/decision/",
        &[
            "BlockedIndexerSpecificationFixture.json",
            "MonitoredMovieSpecificationFixture.json",
        ],
    ) {
        let id = case["id"].as_str().unwrap();
        if !RAD.contains(&id) || !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let actual = if given["blocked_indexers"].is_array() {
            match blocked_indexer(given).await {
                Delayed::Grabbed => super::accepted(true),
                Delayed::KeptWaiting => json!({ "accepted": false, "rejection_type": "Temporary" }),
                Delayed::Dropped => json!({ "accepted": false, "rejection_type": "Permanent" }),
            }
        } else {
            let movie = Library {
                title_monitored: given["movie"]["monitored"]
                    .as_bool()
                    .expect("movie.monitored"),
                season_monitored: true,
                episodes: &[],
            };
            super::accepted(match given["search"]["kind"].as_str() {
                Some("rss") => rss_grabs(movie).await,
                Some("search") if given["search"]["user_invoked"] == true => {
                    operator_search_grabs(movie).await
                }
                other => panic!("harness: no mapping for search {other:?}"),
            })
        };
        suite.check(id, case["expect"].clone(), actual);
    }
    suite.finish();
}

fn cases(dir: &str, files: &[&str]) -> Vec<Value> {
    files
        .iter()
        .flat_map(|file| corpus::<Vec<Value>>(&format!("{dir}{file}")))
        .collect()
}

async fn blocked_indexer(given: &Value) -> Delayed {
    let release = &given["release"]["indexer_id"];
    let blocked = given["blocked_indexers"]
        .as_array()
        .expect("blocked_indexers");
    delayed_release(blocked.iter().any(|entry| entry["provider_id"] == *release)).await
}

async fn series_case(given: &Value, episodes: &Value) -> bool {
    let episodes: Vec<bool> = episodes
        .as_array()
        .expect("episodes")
        .iter()
        .map(|episode| episode["monitored"].as_bool().expect("episode.monitored"))
        .collect();
    let series = Library {
        title_monitored: given["series"]["monitored"]
            .as_bool()
            .expect("series.monitored"),
        season_monitored: true,
        episodes: &episodes,
    };
    let search = &given["search_criteria"];
    if search.is_null() {
        return rss_grabs(series).await;
    }
    match search["kind"].as_str() {
        Some("single_episode") if search["monitored_episodes_only"] != true => {
            operator_search_grabs(series).await
        }
        Some("single_episode" | "season") => wanted_search_targets(series).await > 0,
        other => panic!("harness: no mapping for search {other:?}"),
    }
}
