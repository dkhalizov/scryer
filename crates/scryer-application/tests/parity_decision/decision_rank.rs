//! Parity net, stream `decision_rank`: PrioritizeDownloadDecisionFixture.
//!
//! Suites (nextest names `decision_rank::<fn>`):
//!
//! - `son_decision_rank`: SON-DECISION-1000..1028 without 1005, 1009, 1013, 1019.
//! - `rad_decision_rank`: RAD-DECISION-1000..1024 without 1015.
//!
//! # Scryer functions under test
//!
//! The two sorts of an automatic search, in production's order:
//!
//! 1. `search_rank` + `SearchRank::compare` (`catalog/release_search.rs`,
//!    `acquisition/scoring.rs`), the sort of the scored results: the head
//!    (blocked, profile gates, score, size fit), then preferred protocol,
//!    coverage, episode count, episode number, indexer priority, seeders,
//!    peers, usenet age.
//! 2. `compare_release_search_results` (`RankHead::compare`), the stable re-sort
//!    after evaluation, when the decision carries its revision preference.
//!
//! The decisions they read come from `evaluate_profile_requirements`, a
//! `UserRule` custom-format contribution, `apply_size_requirement` and
//! `apply_min_score_gate`. Two adjacent candidates that tie in both sorts are
//! reported as `"tie (no Scryer preference): a = b"` instead of a label:
//! production would keep arrival order there, so the verdict must not depend on
//! corpus order.
//!
//! # Translation table (reference term -> Scryer term)
//!
//! - Quality name -> root `quality()` table; revision version v -> Scryer
//!   revision v - 1; `real` > 0 -> no Scryer field (red).
//! - `custom_format_score` / `custom_formats` -> one `UserRule` contribution on
//!   the decision (root `cf_score`), then `apply_min_score_gate`.
//! - `config.download_propers_and_repacks` -> root `propers()`
//!   (DoNotPrefer -> `ignore_proper_repack`, DoNotUpgrade -> red).
//! - Revision preference -> production `revision_preference` over an empty
//!   title subject, as `release_search.rs` sets it (no file on disk).
//! - `quality_definition.preferred_size` non-null -> red: no per-quality
//!   preferred size setting (Scryer's size fit uses its own bitrate).
//! - `series.runtime` / `movie.runtime` -> the runtime of the size basis;
//!   `size_mb` -> `size_bytes`.
//! - `protocol` -> `source_kind`; `delay_profile.preferred_protocol` -> the
//!   preferred source kind ("nzb" / "torrent").
//! - `episodes[].episode` -> the parsed episode numbers; `full_season` -> a
//!   season pack, which names no episode.
//! - `indexer_priority` -> the indexer's configured priority; absent on every
//!   candidate of a case (torrent cases) -> 0 for all.
//! - `seeders` / `peers` -> the listing's `extra` keys, as an indexer plugin
//!   fills them; `age_days` -> `published_at` offset from the fixed NOW.
//! - Coverage distance is 0: the fixtures name no search request.
//! - Comparison: Sonarr `{first}` -> the first label; `{order}` -> as many
//!   leading labels as the reference lists. Radarr always gives `{order}`; the
//!   one-label cases assert only `qualifiedReports.First()` there. Only the
//!   length and the key are read from `expect`, never a label.
//!
//! # Ignored keys
//!
//! `languages` (neutral rank), `movie.title`, `title`, `series_type`,
//! `release_class`, candidate episode ids.
//!
//! # Not mapped (waived, D155 / D104)
//!
//! - SON 1005, 1019; RAD 1015: size fit replaces the reference's preferred size
//!   by design, and here it disagrees with the age step.
//! - SON 1013: anime.
//! - SON 1009 (no episodes does not throw): the comparator cannot fail, a
//!   `{throws: false}` result would be vacuous.

use std::cmp::Ordering;

use scryer_application::parity_seams::{
    AdmissionScope, AdmissionSubject, CandidateFacts, CoverageSizeBasis, Incumbent,
    apply_min_score_gate, apply_size_requirement, compare_release_search_results,
    revision_preference, search_rank,
};
use scryer_application::{
    IndexerSearchResult, ParsedEpisodeMetadata, ParsedEpisodeReleaseType, ScoringSource,
};
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

const SON_RANK: &[&str] = &[
    "SON-DECISION-1000",
    "SON-DECISION-1001",
    "SON-DECISION-1002",
    "SON-DECISION-1003",
    "SON-DECISION-1004",
    "SON-DECISION-1006",
    "SON-DECISION-1007",
    "SON-DECISION-1008",
    "SON-DECISION-1010",
    "SON-DECISION-1011",
    "SON-DECISION-1012",
    "SON-DECISION-1014",
    "SON-DECISION-1015",
    "SON-DECISION-1016",
    "SON-DECISION-1017",
    "SON-DECISION-1018",
    "SON-DECISION-1020",
    "SON-DECISION-1021",
    "SON-DECISION-1022",
    "SON-DECISION-1023",
    "SON-DECISION-1024",
    "SON-DECISION-1025",
    "SON-DECISION-1026",
    "SON-DECISION-1027",
    "SON-DECISION-1028",
];
const RAD_RANK: &[&str] = &[
    "RAD-DECISION-1000",
    "RAD-DECISION-1001",
    "RAD-DECISION-1002",
    "RAD-DECISION-1003",
    "RAD-DECISION-1004",
    "RAD-DECISION-1005",
    "RAD-DECISION-1006",
    "RAD-DECISION-1007",
    "RAD-DECISION-1008",
    "RAD-DECISION-1009",
    "RAD-DECISION-1010",
    "RAD-DECISION-1011",
    "RAD-DECISION-1012",
    "RAD-DECISION-1013",
    "RAD-DECISION-1014",
    "RAD-DECISION-1016",
    "RAD-DECISION-1017",
    "RAD-DECISION-1018",
    "RAD-DECISION-1019",
    "RAD-DECISION-1020",
    "RAD-DECISION-1021",
    "RAD-DECISION-1022",
    "RAD-DECISION-1023",
    "RAD-DECISION-1024",
];

#[test]
fn son_decision_rank() {
    rank_suite(
        "corpus/reference/sonarr/decision/PrioritizeDownloadDecisionFixture.json",
        SON_RANK,
        "candidates",
        "scryer-application::parity_decision::son_decision_rank",
    );
}

#[test]
fn rad_decision_rank() {
    rank_suite(
        "corpus/reference/radarr/decision/PrioritizeDownloadDecisionFixture.json",
        RAD_RANK,
        "releases",
        "scryer-application::parity_decision::rad_decision_rank",
    );
}

fn rank_suite(file: &str, mapped: &[&str], key: &str, name: &str) {
    let Some(mut suite) = Suite::open(name) else { return };
    let cases: Vec<Value> = corpus(file);
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        if !mapped.contains(&id) || !suite.wants(id) {
            continue;
        }
        let outcome = rank_case(&case["input"]["given"], key).map(|labels| {
            match case["expect"]["order"].as_array() {
                Some(order) => {
                    json!({ "order": labels.iter().take(order.len()).collect::<Vec<_>>() })
                }
                None => json!({ "first": labels.first() }),
            }
        });
        super::record(&mut suite, id, &case["expect"], Some(outcome));
    }
    suite.finish();
}

/// The labels best first, as an automatic search leaves them.
fn rank_case(g: &Value, key: &str) -> Result<Vec<String>, String> {
    // Every candidate names its quality (header, D54).
    let named: Vec<_> = g[key].as_array().into_iter().flatten()
        .filter_map(|c| super::side(&c["quality"], None, 0).ok())
        .map(|s| s.q)
        .collect();
    let profile = super::build_profile(&super::fixture_spec(&g["profile"], &g["config"])?, &named)?;
    if !g["quality_definition"]["preferred_size"].is_null() {
        return Err("no Scryer setting for a per-quality preferred size (quality definition preferredSize, MB/min); Scryer's size fit uses its own expected bitrate".into());
    }
    let (facet, runtime) = if g["series"].is_object() {
        ("series", &g["series"]["runtime"])
    } else {
        ("movie", &g["movie"]["runtime"])
    };
    let basis = CoverageSizeBasis::single(runtime.as_i64().map(|minutes| minutes as i32));
    let preferred = match super::source_kind(&g["delay_profile"]["preferred_protocol"]) {
        Some(scryer_application::DownloadSourceKind::NzbUrl) => "nzb",
        Some(scryer_application::DownloadSourceKind::TorrentFile) => "torrent",
        other => return Err(format!("no preferred protocol for {other:?}")),
    };
    let mut ranked: Vec<(String, IndexerSearchResult, _)> = Vec::new();
    for cand in g[key].as_array().ok_or("no candidate list")? {
        let label = cand["label"].as_str().unwrap().to_string();
        let side = super::side(&cand["quality"], None, 0)?;
        let mut release = super::parsed(&side);
        if let Some(episodes) = cand["episodes"].as_array() {
            let pack = cand["full_season"].as_bool() == Some(true);
            release.episode = Some(ParsedEpisodeMetadata {
                season: Some(1),
                episode_numbers: if pack {
                    Vec::new()
                } else {
                    episodes
                        .iter()
                        .filter_map(|e| e["episode"].as_u64())
                        .map(|n| n as u32)
                        .collect()
                },
                release_type: match (pack, episodes.len()) {
                    (true, _) => ParsedEpisodeReleaseType::SeasonPack,
                    (false, 1) => ParsedEpisodeReleaseType::SingleEpisode,
                    (false, _) => ParsedEpisodeReleaseType::MultiEpisode,
                },
                ..Default::default()
            });
        }
        let size_bytes = Some(cand["size_mb"].as_i64().unwrap_or(0) * 1_048_576);
        let mut decision = super::requirements(&profile, &side);
        let score = super::cf_score(&g["profile"], cand);
        if score != 0 {
            decision.log_with_source(
                "custom_format_score",
                score,
                ScoringSource::UserRule {
                    id: "custom_format_score".into(),
                    name: "custom_format_score".into(),
                },
            );
        }
        apply_size_requirement(
            &mut decision,
            &profile,
            &release,
            size_bytes,
            Some(facet),
            basis,
        );
        apply_min_score_gate(&profile, &mut decision);
        // As release_search.rs sets it: production `revision_preference` over
        // the title subject (empty here: no file on disk).
        let facts = CandidateFacts::new(decision.tier_index, side.revision, decision.preference_score)
            .with_profile_policy(side.group.as_deref(), &profile.criteria);
        decision.revision_preference =
            revision_preference(facts, &AdmissionSubject::new(AdmissionScope::Title, Vec::<(Incumbent, bool)>::new()));
        let age = cand["age_days"].as_i64().unwrap_or(0);
        let mut result = IndexerSearchResult {
            indexer_id: None,
            source: String::new(),
            title: label.clone(),
            link: None,
            download_url: Some(format!("parity://{label}")),
            source_kind: super::source_kind(&cand["protocol"]),
            size_bytes,
            published_at: Some((super::now() - chrono::Duration::days(age)).to_rfc3339()),
            thumbs_up: None,
            thumbs_down: None,
            indexer_languages: None,
            indexer_subtitles: None,
            indexer_grabs: None,
            password_hint: None,
            parsed_release_metadata: None,
            quality_profile_decision: None,
            extra: ["seeders", "peers"]
                .into_iter()
                .filter(|key| !cand[*key].is_null())
                .map(|key| (key.to_string(), cand[key].clone()))
                .collect(),
            response_attributes: Default::default(),
            guid: None,
            info_url: None,
            provenance: None,
            candidate_token: None,
            queue_scope: None,
            coverage_scope: None,
            auto_eligible: None,
            auto_decision_code: None,
            auto_decision_summary: None,
            release_listing_json: None,
            http: None,
        };
        let rank = search_rank(
            &result,
            &release,
            &decision,
            preferred,
            0,
            cand["indexer_priority"].as_i64().unwrap_or(0),
            super::now(),
        );
        result.parsed_release_metadata = Some(release);
        result.quality_profile_decision = Some(decision);
        ranked.push((label, result, rank));
    }
    ranked.sort_by(|a, b| a.2.compare(&b.2));
    ranked.sort_by(|a, b| compare_release_search_results(&a.1, &b.1));

    let tied = |a: usize, b: usize| {
        let (Some(a), Some(b)) = (ranked.get(a), ranked.get(b)) else {
            return None;
        };
        (compare_release_search_results(&a.1, &b.1) == Ordering::Equal
            && a.2.compare(&b.2) == Ordering::Equal)
            .then(|| format!("tie (no Scryer preference): {} = {}", a.0, b.0))
    };
    Ok((0..ranked.len())
        .map(|i| tied(i, i + 1).unwrap_or_else(|| ranked[i].0.clone()))
        .collect())
}
