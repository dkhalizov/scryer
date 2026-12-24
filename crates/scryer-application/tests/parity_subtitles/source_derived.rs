//! Parity net, area `subtitles`, stream "source-derived" (P54, groups
//! maintenance-33 and maintenance-34): Bazarr behaviours that have no
//! reference test, only an implementing source. The expectations are in the
//! hand-authored corpus file `corpus/reference/bazarr/subtitles/source_derived.json`
//! (each case cites its Bazarr line); the Scryer side runs the production
//! functions.
//!
//! Suite `baz_subtitles_source` (nextest `subtitles::...::baz_subtitles_source`):
//! BAZ-SUBTITLES-0004, 0005, 0006, 0007, 0008, 0012, 0013, 0014, 0015, 0016, 0017.
//! BAZ-SUBTITLES-0010 is checked in `priv_subtitles::baz_subtitles_cfg_scene_name`
//! (same probe as 5017).
//!
//! # Scryer functions under test
//!
//! - 0004: `percent_to_raw_threshold` and `SubtitleScoreKind::max_score`.
//! - 0005..0007: `wanted::subtitles_due_for_upgrade` with the caller's cut-offs
//!   `SUBTITLE_UPGRADE_CUTOFF_EPISODE` / `_MOVIE`. Probes per Bazarr history
//!   action: downloaded, manual search and upgraded are one Scryer row (an
//!   interactive download is recorded as a downloaded row), translated is a
//!   machine-translated row with no score, synced is a scored row with
//!   `synced`. Scryer's rows carry no history action, so 0005 compares the
//!   resulting candidate set.
//! - 0008: `wanted::subtitle_kind_satisfies`.
//! - 0012: `wanted::pick_best_subtitle` (made `pub`, a seam only). Covers two
//!   of its three clauses (best first, a below-minimum result ends the
//!   choice); the third, the second sort key (score without hash), is NOT
//!   probed: a hash match drops the other matches before Scryer scores, so
//!   `SubtitleMatch` has no such field. A green 0012 therefore says nothing
//!   about ties.
//! - 0013: `wanted::pick_best_subtitle` with the minimum from
//!   `percent_to_raw_threshold` and `episode_unverified` set as the plugin
//!   adapter sets it (`scoring::episode_identity_matched`; the adapter itself is
//!   private to `scryer-plugins` and has its own unit test there).
//! - 0014: `download::build_subtitle_path` with the code `normalize_language`
//!   gives (the code the production cycle passes).
//! - 0015: `wanted::satisfied_by_saved` (made `pub`, a seam only).
//! - 0016: `download::download_and_save` with a provider that returns an SRT
//!   (the production write path). Scryer's only text detector,
//!   `external_probe.rs` `looks_like_hearing_impaired_srt`, runs on discovered
//!   sidecar files (behind `runtime-media-analysis`), never on a downloaded
//!   one: the saved file is named from the flag it was given, so the cases with
//!   HI marks in the text are red. A fix could reuse that detector.
//! - 0017: `compute_verified_score`. The expected score is the sum of the
//!   0057 weight table over the matches Bazarr counts.
//!
//! # Not mapped (tests: []), with reasons
//!
//! - BAZ-SUBTITLES-0001, 0002, 0003, 0011: mapped in `crates/scryer/tests/parity_flow.rs`
//!   (`subtitle_cycle`), they are decided in the async search cycle.
//! - BAZ-SUBTITLES-0009: the podnapisi foreign-only flags are set inside the
//!   provider plugin (an external artifact); the host passes no such flag.
//! - BAZ-SUBTITLES-0018: the hearing_impaired match (+1 when the candidate's
//!   flag equals the query's preference) is added in
//!   `scryer-plugins/src/subtitle_adapter.rs` `map_candidate_to_match`, a
//!   private function of another crate; the host only passes
//!   `Some(pref.hearing_impaired)` (`orchestration.rs:2560`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use chrono::Utc;
use scryer_application::subtitles::download::{build_subtitle_path, normalize_language};
use scryer_application::subtitles::scoring::{
    SubtitleScoreKind, compute_verified_score, episode_identity_matched, manual_episode_identity_matched,
    percent_to_raw_threshold,
};
use scryer_application::subtitles::wanted::{
    SUBTITLE_UPGRADE_CUTOFF_EPISODE, SUBTITLE_UPGRADE_CUTOFF_MOVIE, SubtitleLanguagePref,
    pick_best_subtitle, satisfied_by_saved, subtitle_kind_satisfies, subtitles_due_for_upgrade,
};
use scryer_application::subtitles::download::download_and_save;
use scryer_application::subtitles::provider::{SubtitleFile, SubtitleProvider, SubtitleQuery};
use scryer_application::subtitles::SubtitleMatch;
use scryer_application::AppResult;
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

use super::{download, kind, prefs};

fn names(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn set(names: &[String]) -> HashSet<String> {
    names.iter().cloned().collect()
}

fn flags(value: &Value) -> (bool, bool) {
    (value[0].as_bool().unwrap(), value[1].as_bool().unwrap())
}

fn search_result(id: &str, score: i32) -> SubtitleMatch {
    SubtitleMatch {
        provider: "parity".into(),
        provider_file_id: id.into(),
        language: "eng".into(),
        release_info: None,
        score,
        score_percent: 0,
        hearing_impaired: false,
        forced: false,
        ai_translated: false,
        machine_translated: false,
        uploader: None,
        download_count: None,
        hash_matched: false,
        episode_unverified: false,
        manual_episode_unverified: false,
        provider_config_id: None,
    }
}

struct FixedProvider(Vec<u8>);

#[async_trait::async_trait]
impl SubtitleProvider for FixedProvider {
    async fn search(&self, _query: &SubtitleQuery) -> AppResult<Vec<SubtitleMatch>> {
        Ok(Vec::new())
    }

    async fn download(&self, _provider_file_id: &str) -> AppResult<SubtitleFile> {
        Ok(SubtitleFile {
            content: self.0.clone(),
            format: "srt".into(),
            filename: None,
            content_type: None,
        })
    }

    fn name(&self) -> &str {
        "parity"
    }
}

/// Runs the production download-and-save for a provider that returns
/// `content` as an SRT, next to `/tmp/<dir>/Movie.mkv`. Returns the saved
/// file's name and bytes.
pub(super) fn save_downloaded(
    content: &[u8],
    language: &str,
    hearing_impaired: bool,
) -> (String, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("Movie.mkv");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (path, _, _) = rt
        .block_on(download_and_save(
            &FixedProvider(content.to_vec()),
            "parity-file",
            &video,
            language,
            false,
            hearing_impaired,
        ))
        .expect("save the downloaded subtitle");
    (
        path.file_name().unwrap().to_str().unwrap().to_string(),
        std::fs::read(&path).unwrap(),
    )
}

/// Bazarr's 0057 weight table (name -> score) for a kind.
fn bazarr_weights(kind: &str) -> BTreeMap<String, i64> {
    let cases: Vec<Value> = corpus("corpus/reference/bazarr/subtitles/score.json");
    let case = cases
        .iter()
        .find(|c| c["id"] == "BAZ-SUBTITLES-0057")
        .unwrap();
    case["expect"]["weights"][kind]
        .as_object()
        .unwrap()
        .iter()
        .map(|(n, s)| (n.clone(), s.as_i64().unwrap()))
        .collect()
}

#[test]
fn baz_subtitles_source() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_subtitles::baz_subtitles_source")
    else {
        return;
    };
    let cases: Vec<Value> = corpus("corpus/reference/bazarr/subtitles/source_derived.json");
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let expect = &case["expect"];
        match case["input"]["op"].as_str().unwrap() {
            "min_score_raw" => {
                let mut actual = BTreeMap::new();
                for (name, k) in [
                    ("episode", SubtitleScoreKind::Episode),
                    ("movie", SubtitleScoreKind::Movie),
                ] {
                    let percent = i32::try_from(given[name]["percent"].as_i64().unwrap()).unwrap();
                    actual.insert(
                        name,
                        json!({"max": k.max_score(), "threshold": percent_to_raw_threshold(k, percent)}),
                    );
                }
                suite.check(id, expect.clone(), json!(actual));
            }
            "upgrade_candidates" => {
                let wanted = vec![SubtitleLanguagePref {
                    code: "eng".into(),
                    hearing_impaired: false,
                    forced: false,
                }];
                let mut candidates = BTreeSet::new();
                for action in given["actions"].as_object().unwrap().keys() {
                    let mut row = download("eng", false, false);
                    row.downloaded_at = Utc::now().to_rfc3339();
                    row.score = Some(100);
                    match action.as_str() {
                        "downloaded" | "manual_search" | "upgraded" => {}
                        "translated" => {
                            row.score = None;
                            row.machine_translated = true;
                        }
                        "synced" => row.synced = true,
                        other => panic!("unknown action {other}"),
                    }
                    let rows = [row];
                    let due = subtitles_due_for_upgrade(
                        &wanted,
                        &rows,
                        SUBTITLE_UPGRADE_CUTOFF_EPISODE,
                        Utc::now(),
                    );
                    if !due.is_empty() {
                        candidates.insert(action.clone());
                    }
                }
                let not_candidate: Vec<String> = given["actions"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|a| !candidates.contains(*a))
                    .cloned()
                    .collect();
                suite.check(
                    id,
                    json!({
                        "candidate_actions": names(&expect["candidate_actions"]),
                        "not_candidate": names(&expect["not_candidate"]),
                    }),
                    json!({
                        "candidate_actions": candidates.into_iter().collect::<Vec<_>>(),
                        "not_candidate": not_candidate,
                    }),
                );
            }
            "upgrade_cap" => {
                let cutoff = match given["kind"].as_str().unwrap() {
                    "episode" => SUBTITLE_UPGRADE_CUTOFF_EPISODE,
                    _ => SUBTITLE_UPGRADE_CUTOFF_MOVIE,
                };
                let wanted = vec![SubtitleLanguagePref {
                    code: "eng".into(),
                    hearing_impaired: false,
                    forced: false,
                }];
                let mut by_score = BTreeMap::new();
                for score in given["scores"].as_array().unwrap() {
                    let score = i32::try_from(score.as_i64().unwrap()).unwrap();
                    let mut row = download("eng", false, false);
                    row.downloaded_at = Utc::now().to_rfc3339();
                    row.score = Some(score);
                    let rows = [row];
                    let due = subtitles_due_for_upgrade(&wanted, &rows, cutoff, Utc::now());
                    by_score.insert(score.to_string(), !due.is_empty());
                }
                suite.check(
                    id,
                    json!({"cap": expect["cap"], "candidate_by_score": expect["candidate_by_score"]}),
                    json!({"cap": cutoff, "candidate_by_score": by_score}),
                );
            }
            "item_satisfied" => {
                let pref = prefs(&json!([given["item"].clone()])).remove(0);
                let mut actual = BTreeMap::new();
                for (name, f) in given["subtitles"].as_object().unwrap() {
                    let (hi, forced) = flags(f);
                    actual.insert(name.clone(), subtitle_kind_satisfies(&pref, hi, forced));
                }
                let expected: BTreeMap<String, bool> = expect
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(n, v)| (n.clone(), v.as_bool().unwrap()))
                    .collect();
                suite.check(id, expected, actual);
            }
            "pick_best" => {
                let want = SubtitleLanguagePref {
                    code: "eng".into(),
                    hearing_impaired: false,
                    forced: false,
                };
                let minimum = i32::try_from(given["minimum"].as_i64().unwrap()).unwrap();
                let results: Vec<SubtitleMatch> = given["candidates"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(n, s)| search_result(n, i32::try_from(s.as_i64().unwrap()).unwrap()))
                    .collect();
                let refs: Vec<&SubtitleMatch> = results.iter().collect();
                let best = pick_best_subtitle(&refs, &want, minimum).map(|m| m.provider_file_id.clone());
                let none = pick_best_subtitle(&refs, &want, 101).map(|m| m.provider_file_id.clone());
                suite.check(
                    id,
                    json!({"best": expect["best"], "all_below_minimum": expect["all_below_minimum"]}),
                    json!({"best": best, "all_below_minimum": none}),
                );
            }
            "episode_series_check" => {
                let k = SubtitleScoreKind::Episode;
                let percent = i32::try_from(given["minimum_percent"].as_i64().unwrap()).unwrap();
                let threshold = percent_to_raw_threshold(k, percent);
                let others = names(&given["others"]);
                let mut actual = BTreeMap::new();
                for (name, probe) in given["probes"].as_object().unwrap() {
                    let mut matches = set(&others);
                    matches.extend(names(probe));
                    let score = compute_verified_score(&k.weights(), k, &matches, false);
                    // fork (P59): the adapter's flag, through the production automatic pick.
                    let candidate = SubtitleMatch {
                        episode_unverified: !episode_identity_matched(&matches),
                        manual_episode_unverified: !manual_episode_identity_matched(&matches),
                        ..search_result(name, score)
                    };
                    let want = SubtitleLanguagePref {
                        code: "eng".into(),
                        hearing_impaired: false,
                        forced: false,
                    };
                    let kept = pick_best_subtitle(&[&candidate], &want, threshold).is_some();
                    actual.insert(name.clone(), kept);
                }
                let expected: BTreeMap<String, bool> = expect
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(n, v)| (n.clone(), v.as_bool().unwrap()))
                    .collect();
                suite.check(id, expected, actual);
            }
            "subtitle_file_name" => {
                let video = Path::new(given["video"].as_str().unwrap());
                let code = normalize_language(given["language"].as_str().unwrap()).unwrap();
                let mut actual = BTreeMap::new();
                for (name, f) in given["probes"].as_object().unwrap() {
                    let (hi, forced) = flags(f);
                    let path = build_subtitle_path(video, &code, "srt", forced, hi);
                    actual.insert(
                        name.clone(),
                        path.file_name().unwrap().to_str().unwrap().to_string(),
                    );
                }
                let expected: BTreeMap<String, String> = expect
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(n, v)| (n.clone(), v.as_str().unwrap().to_string()))
                    .collect();
                suite.check(id, expected, actual);
            }
            "first_per_language" => {
                let saved: Vec<(String, bool, bool)> = given["saved"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| {
                        (
                            s[0].as_str().unwrap().to_string(),
                            s[1].as_bool().unwrap(),
                            s[2].as_bool().unwrap(),
                        )
                    })
                    .collect();
                let mut actual = BTreeMap::new();
                for (name, w) in given["wanted"].as_object().unwrap() {
                    let want = SubtitleLanguagePref {
                        code: w[0].as_str().unwrap().to_string(),
                        hearing_impaired: w[1].as_bool().unwrap(),
                        forced: w[2].as_bool().unwrap(),
                    };
                    actual.insert(name.clone(), satisfied_by_saved(&saved, &want));
                }
                let expected: BTreeMap<String, bool> = expect
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(n, v)| (n.clone(), v.as_bool().unwrap()))
                    .collect();
                suite.check(id, expected, actual);
            }
            "hash_verification" => {
                let mut expected = BTreeMap::new();
                let mut actual = BTreeMap::new();
                for (name, probe) in given["probes"].as_object().unwrap() {
                    let k = kind(probe["kind"].as_str().unwrap());
                    let table = bazarr_weights(probe["kind"].as_str().unwrap());
                    let counted = names(&expect[name]);
                    let sum: i64 = counted.iter().map(|n| table[n]).sum();
                    let special = probe["special"].as_bool().unwrap_or(false);
                    let matches = set(&names(&probe["matches"]));
                    let score = compute_verified_score(&k.weights(), k, &matches, special);
                    expected.insert(name.clone(), sum);
                    actual.insert(name.clone(), i64::from(score));
                }
                suite.check(id, expected, actual);
            }
            "hi_text_save" => {
                let mut actual = BTreeMap::new();
                for (name, probe) in given["probes"].as_object().unwrap() {
                    let srt = format!(
                        "1\n00:00:01,000 --> 00:00:02,000\n{}\n",
                        probe[1].as_str().unwrap()
                    );
                    // not flagged hearing-impaired: Bazarr decides from the text
                    let (file_name, _) =
                        save_downloaded(srt.as_bytes(), probe[0].as_str().unwrap(), false);
                    actual.insert(name.clone(), file_name.contains(".hi."));
                }
                let expected: BTreeMap<String, bool> = expect
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(n, v)| (n.clone(), v.as_bool().unwrap()))
                    .collect();
                suite.check(id, expected, actual);
            }
            other => panic!("unknown op {other}"),
        }
    }
    suite.finish();
}

/// BAZ-SUBTITLES-0068 (upgrade.py:139, download.py:102): an upgrade that lands
/// on another path deletes the replaced file. No corpus case: the expectation
/// is the one outcome below. The scenario is the lib test
/// `subtitle_permissions::a_subtitle_upgrade_on_another_path_deletes_the_replaced_file_and_row`
/// (P71), reached through `parity_support::subtitles`.
#[test]
fn baz_subtitles_upgrade_deletes_previous() {
    let Some(mut suite) =
        Suite::open("scryer-application::parity_subtitles::baz_subtitles_upgrade_deletes_previous")
    else {
        return;
    };
    let id = "BAZ-SUBTITLES-0068";
    if suite.wants(id) {
        let actual = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(scryer_application::parity_support::subtitles::subtitle_upgrade_on_another_path());
        // (movie rows, score, new path is .en.srt, new file exists, replaced file exists)
        suite.check(id, (1, Some(120), true, true, false), actual);
    }
    suite.finish();
}
