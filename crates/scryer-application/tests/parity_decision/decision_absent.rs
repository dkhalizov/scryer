//! Parity net, stream `decision_absent`: MaximumSize, ReleaseRestrictions and
//! IndexerTag, recorded red (D29: Scryer has the behaviour, not the
//! reference's setting).
//!
//! Suites (nextest names `decision_absent::<fn>`):
//!
//! - `son_decision_absent`: SON-DECISION-0094..0098, 1074..1091, 1183..1188, 1204..1210.
//! - `rad_decision_absent`: RAD-DECISION-0065..0069, 1061..1078, 0090..0096.
//!
//! Selection (before `wants`): the corpus files
//! `MaximumSizeSpecificationFixture.json`, `ReleaseRestrictionsSpecificationFixture.json`
//! and the IndexerTag fixture (`RssSync.IndexerTagSpecificationFixture.json` for
//! Sonarr, `IndexerTagSpecificationFixture.json` for Radarr) of the app, kept
//! only when `missing_field` is `Some`.
//!
//! # Scryer functions under test
//!
//! None. A call would be vacuous: `apply_implausible_size_limits`
//! (`quality/profile.rs`) returns early without a runtime and a quality,
//! which the fixtures do not give; there is no setting to put release-profile
//! terms in (translating them into Rego would put the matching logic in the
//! test); and `indexer_search_eligibility` (`contracts.rs`) takes a per-scope
//! routing plan, so turning indexer/title tags into one would be harness
//! logic. Every case is recorded as a failure with the reason, as the
//! root AcceptableSize branch does (including cases the reference accepts).
//!
//! # Translation table (reference term -> Scryer term)
//!
//! - `config.maximum_size_mb` (Settings > Indexers > Maximum Size, 0 = off) ->
//!   no Scryer field (red). Scryer caps size only per quality and runtime
//!   (`size_implausible_for_quality`, `quality/profile.rs`) or through user
//!   rules / imported custom formats (`SizeSpecification` -> `size_bytes`
//!   range, `rules/arr_custom_format/specifications.rs:444`).
//! - `release_profiles[].required` / `.ignored` (plain = contains, `/re/` =
//!   regex) -> no Scryer field (red). Scryer filters titles only through user
//!   rules / imported custom formats (`ReleaseTitleSpecification` -> regex on
//!   `raw_title`, `rules/arr_custom_format/translate.rs:595`; BLOCK_SCORE or
//!   min score).
//! - `indexers.<id>.tags` / `indexer.tags` intersected with `series.tags` /
//!   `movie.tags` -> no Scryer field (red). Scryer restricts indexers per
//!   library/facet scope (`indexer.routing:<scope>` setting ->
//!   `IndexerRoutingPlan`, `IndexerRoutingEntry.enabled`, checked by
//!   `indexer_search_eligibility`, `contracts.rs`, at query time).
//! - Ignored input keys: `release.size_mb`, `release.title`, `release.indexer_id`,
//!   `series.tags` / `movie.tags`, `episodes`, `search`, `unknown_indexer_ids`,
//!   `note`. Expect is not read.
//!
//! DeletedEpisodeFile (SON 1183..1188, `RssSync.DeletedEpisodeFileSpecificationFixture.json`,
//! Sonarr only; P58) calls `deleted_incumbent_file_refusal` (release_search.rs,
//! the RSS lane's gate in rss.rs): each `episodes[].file` is an `Incumbent` at
//! `series.path` + `relative_path` (both through the test's AsOsAgnostic: `C:\`
//! becomes `/`, backslashes become slashes), `files_on_disk` answers `exists`,
//! and `search` present means not the RSS lane. accepted = not refused.
//! `config.auto_unmonitor_previously_downloaded_episodes` is not read: Scryer
//! has no setting and always gates (D98, our config has it on), so 1183 (off)
//! is red and waived D75(2). Vacuity: 1184 (search) is accepted by the lane
//! flag alone, before any path is looked at.
//!
//! Known reds: all 60, including the cases the reference accepts (cap off,
//! empty profiles, untagged or unknown indexers), and SON-DECISION-1183.
//!
//! # Unmapped (tests: []), with reasons
//!
//! - Retention (SON 1102..1107, RAD 1089..1094): Scryer has no usenet retention
//!   setting and never refuses a release for its age; age only orders results
//!   (`SearchRank.usenet_age_hours`, `acquisition/scoring.rs:174`).
//! - FreeSpace at grab time (SON 0083..0088, RAD 0042..0047): free space is
//!   checked only at import (`import/checks.rs:97`, mapped in `parity_import`).
//! - BlockedIndexer (SON 0057, 0058, RAD 0021, 0022): backoff skips the indexer
//!   before the query, in an async repository-backed method
//!   (`acquisition/convergence.rs:291-303`); no per-release check to call. P54
//!   plan (needs a product change, not test-only): extract the inline
//!   `disabled_until > now` filter as a pure fn and re-export it through
//!   `parity_seams`.
//! - DownloadDecisionMaker (SON 0068-0071, 0073, 0077-0082; RAD 0030-0033,
//!   0038, 0039, 0041): mock specification pipeline, mocked mapping and logs;
//!   Scryer's checks are a fixed sequence (`evaluate_auto_candidate_recording`,
//!   `acquisition/release_search.rs`). The `evaluate_auto_candidate_with_step`
//!   seam (stream `decision_context`) does not help: the cases assert
//!   mock-pipeline interactions, not one candidate's verdict.
//! - SingleEpisodeAge (SON 1112..1121): Scryer never refuses a single in a
//!   season search; ranking is built in private `evaluate_candidate`.
//! - Pending (RAD 1147..1150): `active_pending_release_delay_code`
//!   (`acquisition/release_search.rs`) is private and its overlap flag
//!   comes from the pending repository inside AppUseCase; every expect carries
//!   `pending_queue_reads`, a mock call count.

use scryer_application::AudioLanguageRank;
use scryer_application::parity_seams::{AdmissionScope, AdmissionSubject, Incumbent, deleted_incumbent_file_refusal};
use scryer_parity::{Suite, corpus};
use serde_json::Value;

const MAX_SIZE: &str = "no Scryer field for an absolute maximum release size (Settings > Indexers > Maximum Size); Scryer caps size only per quality and runtime (size_implausible_for_quality, quality/profile.rs) or through user rules / imported custom formats (SizeSpecification -> size_bytes range, rules/arr_custom_format/specifications.rs:444)";
const TERMS: &str = "no Scryer field for release-profile required/ignored terms; Scryer filters titles only through user rules / imported custom formats (ReleaseTitleSpecification -> regex on raw_title, rules/arr_custom_format/translate.rs:595)";
const TAGS: &str = "no Scryer field for indexer/title tags; Scryer restricts indexers per library scope (indexer.routing:<scope> -> IndexerRoutingPlan, indexer_search_eligibility, contracts.rs)";

#[test]
fn son_decision_absent() {
    absent_suite("scryer-application::parity_decision::son_decision_absent", "sonarr");
}

#[test]
fn rad_decision_absent() {
    absent_suite("scryer-application::parity_decision::rad_decision_absent", "radarr");
}

fn absent_suite(name: &str, app: &str) {
    let Some(mut suite) = Suite::open(name) else { return };
    let tag_fixture = if app == "sonarr" {
        "RssSync.IndexerTagSpecificationFixture"
    } else {
        "IndexerTagSpecificationFixture"
    };
    for fixture in ["MaximumSizeSpecificationFixture", "ReleaseRestrictionsSpecificationFixture", tag_fixture] {
        let cases: Vec<Value> = corpus(&format!("corpus/reference/{app}/decision/{fixture}.json"));
        for case in &cases {
            let Some(reason) = missing_field(&case["input"]) else { continue };
            let id = case["id"].as_str().unwrap();
            if !suite.wants(id) {
                continue;
            }
            super::record(&mut suite, id, &case["expect"], Some(Err(reason.into())));
        }
    }
    if app == "sonarr" {
        let cases: Vec<Value> =
            corpus("corpus/reference/sonarr/decision/RssSync.DeletedEpisodeFileSpecificationFixture.json");
        for case in &cases {
            let id = case["id"].as_str().unwrap();
            if suite.wants(id) {
                let accepted = !deleted_file_refused(&case["input"]["given"]);
                super::record(&mut suite, id, &case["expect"], Some(Ok(super::accepted(accepted))));
            }
        }
    }
    suite.finish();
}

/// The reference test's AsOsAgnostic: a `C:\` root becomes `/`.
fn os_agnostic(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("C:").map(str::to_string).unwrap_or(path)
}

fn deleted_file_refused(g: &Value) -> bool {
    let series_path = os_agnostic(g["series"]["path"].as_str().unwrap());
    let on_disk: Vec<String> =
        g["files_on_disk"].as_array().into_iter().flatten().map(|p| os_agnostic(p.as_str().unwrap())).collect();
    let incumbents = g["episodes"].as_array().into_iter().flatten().enumerate().map(|(i, e)| {
        let file = &e["file"];
        let incumbent = Incumbent {
            quality_key: None,
            tier_index: None,
            revision: 0,
            file_id: format!("f{}", file["id"]),
            file_path: format!("{series_path}/{}", os_agnostic(file["relative_path"].as_str().unwrap())),
            release_group: None,
            score: 0,
            language: AudioLanguageRank::default(),
            covers: vec![format!("e{}", i + 1)],
            created_at: super::now().to_rfc3339(),
        };
        (incumbent, true)
    });
    let episodes = (1..=g["episodes"].as_array().map_or(0, Vec::len)).map(|i| format!("e{i}")).collect();
    let subject = AdmissionSubject::new(AdmissionScope::Episodes(episodes), incumbents);
    let is_rss_lane = g["search"].is_null();
    deleted_incumbent_file_refusal(&subject, is_rss_lane, |path| {
        on_disk.iter().any(|p| std::path::Path::new(p) == path)
    })
}

fn missing_field(input: &Value) -> Option<&'static str> {
    let g = &input["given"];
    match input["spec"].as_str()? {
        "MaximumSizeSpecification" if !g["config"]["maximum_size_mb"].is_null() => Some(MAX_SIZE),
        "ReleaseRestrictionsSpecification" if g["release_profiles"].is_array() => Some(TERMS),
        "RssSync.IndexerTagSpecification" | "IndexerTagSpecification"
            if !g["release"]["indexer_id"].is_null() =>
        {
            Some(TAGS)
        }
        _ => None,
    }
}
