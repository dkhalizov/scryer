//! Times one release scored by the bundled rule pack, and prints the entries
//! of a spread of inputs, to prove that a faster engine answers the same:
//! `cargo run --release --example score_bench`.

use std::time::Instant;

use scryer_rules::{
    BuiltinScoreDoc, ContextDoc, PolicyOrigin, ProfileDoc, ReleaseDoc, UserPolicy, UserRuleInput,
    UserRulesEngine, rewrite_package_declaration,
};

const PACK: &str = include_str!("../../scryer-application/src/rules/builtin_trash.json");

fn input(category: &str, group: &str, source: &str, title: &str) -> UserRuleInput {
    UserRuleInput {
        release: ReleaseDoc {
            protocol: None,
            stereoscopy_tokens: vec![],
            stereoscopy: None,
            raw_title: title.to_string(),
            normalized_tokens: title
                .split(['.', '-', ' '])
                .map(str::to_uppercase)
                .collect(),
            quality: Some("2160P".to_string()),
            source: Some(source.to_string()),
            video_codec: Some("H.265".to_string()),
            audio: Some("DDP".to_string()),
            audio_codecs: vec!["DDP".to_string()],
            audio_channels: Some("5.1".to_string()),
            languages_audio: vec!["eng".to_string()],
            indexer_languages: vec![],
            languages_subtitles: vec![],
            is_dual_audio: false,
            is_atmos: true,
            is_dolby_vision: true,
            has_hdr_fallback: false,
            detected_hdr: true,
            is_remux: false,
            is_bd_disk: false,
            is_proper_upload: false,
            is_repack: false,
            revision: 0,
            is_ai_enhanced: false,
            is_hardcoded_subs: false,
            is_password_protected: None,
            is_hdr10plus: false,
            is_hlg: false,
            is_10bit: true,
            is_uncensored: false,
            is_dubs_only: false,
            has_release_group: true,
            is_obfuscated: false,
            is_retagged: false,
            streaming_service: Some("NF".to_string()),
            edition: None,
            anime_version: None,
            episode_release_type: Some("single_episode".to_string()),
            is_season_pack: false,
            is_multi_episode: false,
            release_group: Some(group.to_string()),
            year: Some(2024),
            parse_confidence: 0.9,
            size_bytes: Some(8_000_000_000),
            age_days: Some(5),
            thumbs_up: None,
            thumbs_down: None,
            extra: Default::default(),
        },
        profile: ProfileDoc {
            id: "bench".to_string(),
            name: "Bench".to_string(),
            quality_tiers: vec!["2160P".to_string(), "1080P".to_string()],
            archival_quality: None,
            allow_unknown_quality: false,
            source_allowlist: vec![],
            source_blocklist: vec![],
            video_codec_allowlist: vec![],
            video_codec_blocklist: vec![],
            audio_codec_allowlist: vec![],
            audio_codec_blocklist: vec![],
            atmos_preferred: false,
            dolby_vision_allowed: true,
            detected_hdr_allowed: true,
            prefer_remux: false,
            allow_bd_disk: false,
            allow_upgrades: true,
            prefer_dual_audio: false,
            required_audio_languages: vec![],
            scoring_persona: "balanced".to_string(),
            scoring_overrides: Default::default(),
        },
        context: ContextDoc {
            title_id: Some("bench".to_string()),
            library_name: None,
            media_type: category.to_string(),
            category: category.to_string(),
            original_language: Some("eng".to_string()),
            original_country: None,
            inferred_original_audio_language: "eng".to_string(),
            tags: vec![],
            has_existing_file: false,
            existing_score: None,
            search_mode: "auto".to_string(),
            runtime_minutes: Some(50),
            coverage_total_runtime_minutes: Some(50),
            coverage_member_runtime_minutes: Some(50),
            coverage_member_count: Some(1),
            is_anime: category == "anime",
            is_filler: false,
        },
        builtin_score: BuiltinScoreDoc {
            total: 3200,
            blocked: false,
            codes: vec![],
        },
        file: None,
    }
}

fn main() {
    let pack: serde_json::Value = serde_json::from_str(PACK).unwrap();
    let mut baseline = std::collections::HashSet::new();
    let all = std::env::args().any(|arg| arg == "all");
    let policies = pack["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|rule| all || rule["defaultEnabled"] == true)
        .map(|rule| {
            let id = rule["id"].as_str().unwrap().replace('-', "_");
            if rule["evaluationPhase"] == "baseline" {
                baseline.insert(id.clone());
            }
            UserPolicy {
                name: id.clone(),
                rego_source: rewrite_package_declaration(rule["regoSource"].as_str().unwrap(), &id),
                id,
                origin: PolicyOrigin::System,
                applied_facets: vec![],
            }
        })
        .collect::<Vec<_>>();
    let started = Instant::now();
    let engine = UserRulesEngine::build_with_baseline_rules(&policies, &baseline).unwrap();
    println!("build {:?}", started.elapsed());

    let mut inputs = Vec::new();
    for category in ["movie", "series", "anime"] {
        for (group, source, tag) in [
            ("LUMEN", "WEB-DL", "WEB-DL"),
            ("$TORE-CHILL", "BLURAY", "BluRay"),
            ("9volt", "WEBRIP", "WEBRip.AI.Upscaled"),
            ("NTb", "WEB-DL", "WEB-DL.VOSTFR"),
        ] {
            inputs.push(input(
                category,
                group,
                source,
                &format!("Glass.Harbour.S03E07.2160p.NF.{tag}.DDP5.1.DV.H.265-{group}"),
            ));
        }
    }
    let mut evaluator = engine.evaluator();
    for input in &inputs {
        let result = evaluator.evaluate(input, &input.context.category).unwrap();
        println!(
            "{} {:?} {:?} {:?}",
            input.context.category,
            input.release.release_group,
            result
                .entries
                .iter()
                .map(|entry| (entry.rule_set_id.as_str(), entry.code.as_str(), entry.delta))
                .collect::<Vec<_>>(),
            result.errors
        );
    }

    let rounds: usize = std::env::var("ROUNDS").map_or(100, |n| n.parse().unwrap());
    let started = Instant::now();
    for round in 0..rounds {
        std::hint::black_box(
            evaluator
                .evaluate(&inputs[round % inputs.len()], "series")
                .unwrap(),
        );
    }
    eprintln!(
        "{:?} per score of a release seen before",
        started.elapsed() / rounds as u32
    );
    let mut fresh = inputs[..]
        .iter()
        .cycle()
        .take(rounds)
        .cloned()
        .collect::<Vec<_>>();
    for (round, input) in fresh.iter_mut().enumerate() {
        input.release.raw_title.push_str(&round.to_string());
        input.release.normalized_tokens.push(round.to_string());
        input.release.size_bytes = Some(8_000_000_000 + round as i64);
    }
    let started = Instant::now();
    for input in &fresh {
        std::hint::black_box(evaluator.evaluate(input, "series").unwrap());
    }
    eprintln!(
        "{:?} per score of a new release",
        started.elapsed() / rounds as u32
    );
    for policy in &policies {
        let engine = UserRulesEngine::build(std::slice::from_ref(policy)).unwrap();
        let mut evaluator = engine.evaluator();
        let started = Instant::now();
        for round in 0..rounds {
            let input = &inputs[round % inputs.len()];
            std::hint::black_box(evaluator.evaluate(input, "series").unwrap());
        }
        eprintln!("{:?} {}", started.elapsed() / rounds as u32, policy.id);
    }
    let started = Instant::now();
    for _ in 0..rounds {
        std::hint::black_box(engine.evaluator());
    }
    eprintln!("{:?} per evaluator", started.elapsed() / rounds as u32);
}
