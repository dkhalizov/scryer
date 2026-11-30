//! Stream `quality_profiles`: the arr default-profile seeding rule against
//! Scryer's "no profiles stored, supply the built-ins" rule.
//!
//! Suites: `son_quality_profiles` (SON-QUALITY-0033, 0034) and
//! `rad_quality_profiles` (RAD-QUALITY-0023, 0024): cases with
//! `input.op == "default_profiles"` in
//! `corpus/reference/<app>/quality/quality_profile_service.json` (a top-level
//! JSON array). Other ops in the same file are skipped before `wants()`.
//!
//! Scryer function under test: `parity_seams::ensure_quality_profiles_exist`
//! (settings/runtime/quality_profiles.rs:45), applied by
//! `load_quality_profile_settings` (:338) whenever profiles are loaded.
//!
//! # Translation table
//!
//! - Reference repository `All()` returning n profiles -> the stored list
//!   passed in (n profiles).
//! - `expect.profiles_inserted` (Insert calls) -> number of returned profiles
//!   whose id is not among the input ids.
//! - Reference `Builder<QualityProfile>` existing profiles -> clones of
//!   `builtin_8k_profile` re-identified `existing-1..n` (harness glue; any
//!   valid body works, ids must not collide with Scryer's default ids).
//!
//! # Ignored keys
//!
//! `input.given.custom_formats` (the reference only feeds format items;
//! Scryer's default rule does not look at custom formats), `note`.
//!
//! # Caveat
//!
//! Real startup seeding lives in the binary crate:
//! `crates/scryer/src/settings_bootstrap.rs:1828` `normalize_quality_profile_settings`
//! persists 1080p, 4k and anime through `merge_default_quality_profiles`
//! (:1936). That merge also adds new defaults when every stored profile is an
//! untouched system default, which the reference deliberately does not do.
//! The crate is bin-only, so a test cannot reach either. A fix for 0033/0023
//! must change both places, or the green would not reflect a fresh install.
//!
//! # Profile delete guard (P54)
//!
//! Suites `son_quality_profile_delete` (SON-QUALITY-0035, 0036, 0037) and
//! `rad_quality_profile_delete` (RAD-QUALITY-0025, 0026, 0028): cases with
//! `input.op == "profile_delete"` in the same reference files. Scryer
//! function: `AppUseCase::delete_quality_profile`
//! (settings/runtime/quality_profiles.rs:842), whose guard
//! `ensure_quality_profiles_are_unreferenced` (:479) runs first. The app is the
//! P53 seam `parity_support::profile_delete` (in-memory settings and profile
//! stores, admin user, `lib_tests/parity_profile_delete.rs`).
//!
//! - Arr profile id N -> Scryer profile `profile-N` (profiles 1..3 exist, the
//!   global default is `profile-3`, never a deleted or compared profile).
//! - "Used by a movie / series" -> a title of that facet carrying the
//!   `scryer:quality-profile:profile-N` tag, the title-level reference the
//!   guard counts (`count_by_quality_profile_id`). Radarr `movies: false`
//!   means every movie uses the other profile (1 or 2): one title tagged so.
//!   Sonarr uses `series_profile_ids` (the first list of
//!   `series_profile_ids_one_of`), one series per entry.
//! - Verdict: the arr deletes (`expect.deleted`) iff Scryer's delete is `Ok`
//!   and the profile left the store; an error leaves the stored ids unchanged.
//! - Import list in use (RAD 0026, SON 0037): the guard reads the global
//!   default, category selections, library overrides, request overrides, titles
//!   and pending requests, never a list route's `quality_profile_id`
//!   (scryer-domain lists.rs:200), and `AppUseCase` holds no list store. Recorded
//!   red with that reason; no scenario can be built, so a green needs a product
//!   change first.
//! - Collection in use (RAD 0027) is not mapped: Scryer has no movie
//!   collection entity carrying a profile.
//!
//! # Unmapped (tests: []), with reasons
//!
//! - `delay_profile_reorder` (SON 0017-0021, RAD 0017-0021): concept absent.
//!   Delay profiles carry a user-set `priority` (acquisition/delay_profile.rs:121)
//!   and `upsert_delay_profile` (settings/runtime/quality_profiles.rs:904) stores
//!   it unchanged; no move-after or renumber operation exists.
//! - `acceptable_languages` (RAD 0029-0030): concept absent. A Scryer profile
//!   has no profile language; `criteria.required_audio_languages` is a user
//!   filter, not derived from format scores.

use scryer_application::{QualityProfile, builtin_8k_profile, parity_seams::ensure_quality_profiles_exist};
use scryer_parity::{Suite, corpus};
use scryer_application::parity_support::profile_delete;
use scryer_domain::MediaFacet;
use serde_json::Value;

fn default_profiles(suite_name: &str, file: &str) {
    let Some(mut suite) = Suite::open(suite_name) else { return };
    let cases: Vec<Value> = corpus(file);
    for case in &cases {
        if case["input"]["op"] != "default_profiles" {
            continue;
        }
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let n = case["input"]["given"]["existing_profiles"].as_i64().unwrap();
        let existing: Vec<QualityProfile> = (1..=n)
            .map(|i| {
                let mut p = builtin_8k_profile();
                p.id = format!("existing-{i}");
                p.name = format!("Existing {i}");
                p
            })
            .collect();
        let input_ids: Vec<String> = existing.iter().map(|p| p.id.clone()).collect();
        let out = ensure_quality_profiles_exist(existing);
        let inserted = out.iter().filter(|p| !input_ids.contains(&p.id)).count() as i64;
        let ids: Vec<&str> = out.iter().map(|p| p.id.as_str()).collect();
        super::record(
            &mut suite,
            id,
            case["expect"]["profiles_inserted"].as_i64().unwrap(),
            inserted,
            &format!("ensure_quality_profiles_exist returned {ids:?}"),
        );
    }
    suite.finish();
}

#[test]
fn son_quality_profiles() {
    default_profiles(
        "scryer-application::parity_quality::son_quality_profiles",
        "corpus/reference/sonarr/quality/quality_profile_service.json",
    );
}

#[test]
fn rad_quality_profiles() {
    default_profiles(
        "scryer-application::parity_quality::rad_quality_profiles",
        "corpus/reference/radarr/quality/quality_profile_service.json",
    );
}

/// Profile `n` of the case -> Scryer's profile id.
fn pid(n: i64) -> String {
    format!("profile-{n}")
}

fn profile_delete_cases(suite_name: &str, file: &str, facet: MediaFacet) {
    let Some(mut suite) = Suite::open(suite_name) else { return };
    let cases: Vec<Value> = corpus(file);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    for case in &cases {
        if case["input"]["op"] != "profile_delete" {
            continue;
        }
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let given = &case["input"]["given"];
        let target = given["profile_id"].as_i64().unwrap();
        let in_use = &given["in_use_by"];
        if in_use["collections"].as_bool() == Some(true) {
            continue; // RAD 0027: no Scryer equivalent, left unmapped (header)
        }
        if in_use["import_lists"].as_bool() == Some(true) || given["import_lists_using_profile"].as_i64().unwrap_or(0) > 0 {
            suite.record(
                id,
                false,
                "Scryer's delete guard reads no list route (ListRoute.quality_profile_id) and AppUseCase holds no list store: a profile used by an import list can be deleted",
            );
            continue;
        }
        // One title per use: the profile id each existing title selects.
        let uses: Vec<i64> = if matches!(facet, MediaFacet::Movie) {
            let other = if target == 1 { 2 } else { 1 };
            vec![if in_use["movies"].as_bool().unwrap() { target } else { other }]
        } else {
            let list = given["series_profile_ids"]
                .as_array()
                .or_else(|| given["series_profile_ids_one_of"][0].as_array())
                .unwrap();
            list.iter().map(|v| v.as_i64().unwrap()).collect()
        };
        let expect_deleted = case["expect"]["deleted"].as_bool().unwrap();
        let (outcome, remaining) = rt.block_on(async {
            let fixture = profile_delete::fixture("profile-3", &["profile-1", "profile-2", "profile-3"]).await;
            for n in &uses {
                fixture.add_title(facet.clone(), &pid(*n)).await;
            }
            let outcome = fixture.delete(&pid(target)).await;
            (outcome, fixture.profile_ids().await)
        });
        let deleted = outcome.is_ok() && !remaining.contains(&pid(target));
        suite.record(
            id,
            deleted == expect_deleted,
            if deleted == expect_deleted {
                String::new()
            } else {
                format!("expected deleted={expect_deleted}, got deleted={deleted}; delete result {outcome:?}, profiles left {remaining:?}")
            },
        );
    }
    suite.finish();
}

#[test]
fn son_quality_profile_delete() {
    profile_delete_cases(
        "scryer-application::parity_quality::son_quality_profile_delete",
        "corpus/reference/sonarr/quality/quality_profile_service.json",
        MediaFacet::Series,
    );
}

#[test]
fn rad_quality_profile_delete() {
    profile_delete_cases(
        "scryer-application::parity_quality::rad_quality_profile_delete",
        "corpus/reference/radarr/quality/quality_profile_service.json",
        MediaFacet::Movie,
    );
}
