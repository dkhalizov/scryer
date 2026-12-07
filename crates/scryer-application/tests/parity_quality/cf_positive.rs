//! Stream `cf_positive`: captured custom-format definitions that no captured
//! title matches (so `son_/rad_quality_config` cannot judge them), checked
//! against hand-written positive and near-miss titles instead (P54, D104).
//!
//! Suites: `son_quality_cf_positive` (SON-QUALITY-5032 5035 5036 5040 5041
//! 5043 5044 5046 5049 5051 5052) and `rad_quality_cf_positive`
//! (RAD-QUALITY-5037-5045 5047 5049 5051 5052 5054-5058). Selection
//! (before `wants()`): id prefix `<APP>-QUALITY-5`, ref path ending
//! `config/customformat.json`, fragment `id=N`; entries whose format name has
//! no row in `CASES` are skipped.
//!
//! Scryer path: the one captured format is pasted alone into
//! `translate_arr_custom_formats` (score 1), its Rego loaded into
//! `UserRulesEngine`, and each title evaluated with `raw_title` as Scryer's
//! parse keeps it (the field the translated title spec reads). Fired means the
//! format's score entry is present. Pass needs status Translated, every
//! positive title to fire and no near-miss to fire. A disabled translation
//! (lookaround the Rego translator refuses) is a red with that reason.
//!
//! Expectations are derived by hand from the captured regex under .NET
//! semantics (the arr's engine), not computed: no regex oracle crate with
//! lookbehind is a dependency. Each near-miss is chosen to isolate one clause
//! (an excluded token, a missing year or season token, a negated spec). Note
//! "DTS-HD.HRA": the captured HRA regex `dts[-. ]?(hd[. ]?)?(hr|hi)\b` needs a
//! word boundary after `hr`, so the arr does not match the HRA spelling; only
//! `DTS-HD.HR` and `DTS-HD.Hi-Res` are positives.
//!
//! "Renaming includes it: off" (all captured formats) is not re-asserted
//! here; `son_/rad_quality_config` does that for the formats it can judge.

use super::{
    ArrFormatStatus, ArrSourceApplication, by_id, facet, release_input, rules_engine, translate_one,
};
use scryer_application::parse_release_metadata;
use scryer_parity::{Catalogue, Suite, corpus};
use serde_json::Value;

/// (format name, which app, titles that must fire, titles that must not).
/// App: 'S' Sonarr only, 'R' Radarr only, 'B' both (title tokens only).
type Row = (
    &'static str,
    char,
    &'static [&'static str],
    &'static [&'static str],
);

const CASES: &[Row] = &[
    (
        "BR-DISK",
        'B',
        &[
            "Title.2020.BR-DISK.1080p",
            "Title.2020.Complete.Bluray.AVC.1080p-GRP",
            "Title 2020 Full Blu-ray 1080p-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.x264-GRP",
            "Title.2020.BR-DISK.REMUX.1080p",
            "Title.2020.1080p.WEB-DL.DDP5.1.H.264-GRP",
        ],
    ),
    (
        "Extras",
        'S',
        &[
            "Title.S01.Extras.1080p.WEB-DL-GRP",
            "Title.S02.Bonus.1080p-GRP",
        ],
        &[
            "Title.S01E01.Extras.1080p-GRP",
            "Title.Extras.1080p-GRP",
            "Title.S01.1080p.WEB-DL-GRP",
        ],
    ),
    (
        "Extras",
        'R',
        &[
            "Title.2020.Extras.1080p.BluRay-GRP",
            "Title.2020.Bonus.1080p.BluRay-GRP",
        ],
        &[
            "Title.Extras.1080p.BluRay-GRP",
            "Title.2020.1080p.BluRay-GRP",
        ],
    ),
    (
        "Upscaled",
        'S',
        &[
            "Title.S01E01.1080p.AI.Upscaled.WEB-DL-GRP",
            "Title.S01E01.720p.WEB-DL.AIUS-GRP",
            "Title.S01E01.Regraded.1080p-GRP",
        ],
        &[
            "Title.S01E01.1080p.WEB-DL.DDP5.1.H.264-GRP",
            "Title.S01E01.Upscaled.WEB-DL.1080p-GRP",
        ],
    ),
    (
        "Upscaled",
        'R',
        &[
            "Title.2020.1080p.AI.Upscaled.BluRay-GRP",
            "Title.2020.AIUS.1080p-GRP",
            "Title.2020.1080p.BluRay.GuyZo",
            "Title.2020.1080p.WEB-DL.TheUpscaler",
        ],
        &[
            "Title.2020.1080p.BluRay.x264-GRP",
            "Title.Upscaled.1080p.BluRay-GRP",
        ],
    ),
    // fork (P60): RAD-QUALITY-5038. The group list fires on `-BTM`; a spaced
    // ` - BTM` is no group (P55), so the format must stay quiet.
    (
        "LQ",
        'R',
        &[
            "Title.2020.1080p.BluRay.x264-BTM",
            "Title.2020.1080p.WEB-DL.DDP5.1.H.264-YIFY",
        ],
        &[
            "Title 2020 [2160p iT WEB-DL H265 DV HDR10+ ENG EAC3 Atmos] - BTM",
            "Title.2020.1080p.BluRay.x264-BTMX",
        ],
    ),
    (
        "LQ (Release Title)",
        'R',
        &[
            "Title.2020.1080p.WEBRip.x264-1XBET",
            "Title.2020.1080p.BluRay.x264-D3US",
            "Title.2020.1080p.BluRay.x264-EVO",
            "Title.2020.1080p.BluRay.x264-UnKn0wn",
            "Title.2020.1080p.WEB-DL.DDP5.1.H264-HHWEB",
        ],
        &[
            "Title.2020.1080p.BluRay.x264-SPARKS",
            "Title.2020.1080p.WEB-DL.DDP5.1.H264-EVO",
            "Title.2020.1080p.BluRay.REMUX.AVC-UnKn0wn",
            "Title.2020.1080p.MA.WEB-DL.DDP5.1-HHWEB",
        ],
    ),
    (
        "Repack/Proper",
        'R',
        &[
            "Title.2020.REPACK.1080p.BluRay-GRP",
            "Title.2020.PROPER.1080p-GRP",
        ],
        &[
            "Title.2020.REPACK2.1080p-GRP",
            "Title.2020.REAL.PROPER.1080p-GRP",
            "Title.2020.1080p.BluRay-GRP",
        ],
    ),
    (
        "3D",
        'R',
        &[
            "Title.2020.3D.1080p.BluRay-GRP",
            "Title.2020.Half-SBS.1080p-GRP",
            "Title.2020.1080p.BluRay3D-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.x264-GRP",
            "Title.3D.1080p.BluRay-GRP",
        ],
    ),
    (
        "MP4 container",
        'R',
        &[
            "Title.2020.1080p.WEB-DL.MP4-GRP",
            "Title.2020.1080p.WEB-DL.x264-GRP.mp4",
        ],
        &[
            "Title.2020.1080p.WEB-DL.x264-GRP.mkv",
            "Title.2020.MP41.1080p-GRP",
        ],
    ),
    (
        "Audio: DD+ Atmos",
        'R',
        &[
            "Title.2020.2160p.WEB-DL.DDP5.1.Atmos.H.265-GRP",
            "Title.2020.2160p.WEB-DL.DDPA7.1.H.265-GRP",
        ],
        &[
            "Title.2020.2160p.WEB-DL.DDP5.1.H.265-GRP",
            "Title.2020.2160p.BluRay.TrueHD.Atmos.7.1-GRP",
        ],
    ),
    (
        "Audio: TrueHD Atmos",
        'S',
        &[
            "Title.2020.2160p.WEB-DL.TrueHD.Atmos.7.1.HEVC-GRP",
            "Title.2020.1080p.BluRay.True-HD.7.1.Atmos-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.TrueHD.7.1-GRP",
            "Title.2020.2160p.WEB-DL.DDP5.1.Atmos-GRP",
        ],
    ),
    (
        "Audio: DTS:X",
        'B',
        &[
            "Title.2020.2160p.BluRay.DTS-X.7.1-GRP",
            "Title.2020.2160p.BluRay.DTS:X.7.1-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.DTS.x264-GRP",
            "Title.2020.1080p.BluRay.DTS-HD.MA.5.1-GRP",
        ],
    ),
    (
        "Audio: TrueHD",
        'B',
        &["Title.2020.1080p.BluRay.TrueHD.7.1-GRP"],
        &[
            "Title.2020.1080p.BluRay.TrueHD.Atmos.7.1-GRP",
            "Title.2020.1080p.BluRay.DTS-HD.MA.5.1-GRP",
        ],
    ),
    (
        "Audio: DTS-HD MA",
        'S',
        &["Title.2020.1080p.BluRay.DTS-HD.MA.5.1-GRP"],
        &[
            "Title.2020.1080p.BluRay.DTS-HD.MA.DTS-X.7.1-GRP",
            "Title.2020.1080p.BluRay.DTS-HD.HRA.7.1-GRP",
            "Title.2020.1080p.BluRay.DTS.5.1-GRP",
        ],
    ),
    (
        "Audio: DTS",
        'B',
        &[
            "Title.2020.1080p.BluRay.DTS.5.1-GRP",
            "Title.2020.1080p.BluRay.DTS5.1-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.DTS-HD.MA.5.1-GRP",
            "Title.2020.1080p.BluRay.DTS-ES.5.1-GRP",
            "Title.2020.1080p.BluRay.DTS-X.7.1-GRP",
        ],
    ),
    (
        "Audio: FLAC/PCM",
        'B',
        &[
            "Title.2020.1080p.BluRay.FLAC.2.0-GRP",
            "Title.2020.1080p.BluRay.LPCM.5.1-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.DTS-HD.MA.5.1-GRP",
            "Title.2020.1080p.BluRay.AAC.5.1-GRP",
        ],
    ),
    (
        "Audio: DTS-HD HRA",
        'B',
        &[
            "Title.2020.1080p.BluRay.DTS-HD.HR.7.1-GRP",
            "Title.2020.1080p.BluRay.DTS-HD.Hi-Res-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.DTS-HD.HRA.7.1-GRP",
            "Title.2020.1080p.BluRay.DTS-HD.MA.5.1-GRP",
        ],
    ),
    (
        "Audio: DTS-ES",
        'B',
        &[
            "Title.2020.1080p.BluRay.DTS-ES.5.1-GRP",
            "Title.2020.1080p.BluRay.DTS.ES.6.1-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.DTS-ESX.5.1-GRP",
            "Title.2020.1080p.BluRay.DTS.5.1-GRP",
        ],
    ),
    (
        "Audio: DD",
        'R',
        &[
            "Title.2020.1080p.BluRay.DD5.1.x264-GRP",
            "Title.2020.1080p.BluRay.AC3.x264-GRP",
        ],
        &[
            "Title.2020.1080p.BluRay.DDP5.1.x264-GRP",
            "Title.2020.1080p.BluRay.E-AC3.5.1.x264-GRP",
            "Title.2020.1080p.BluRay.DD+5.1.x264-GRP",
            "Title.2020.1080p.BluRay.TrueHD.AC3.x264-GRP",
        ],
    ),
    (
        "Audio: Stereo",
        'R',
        &[
            "Title.2020.1080p.WEB-DL.AAC2.0.H.264-GRP",
            "Title.2020.1080p.WEB-DL.Stereo.H.264-GRP",
        ],
        &[
            "Title.2020.1080p.WEB-DL.DDP5.1.H.264-GRP",
            "Title.2020.1080p.WEB-DL.AAC1.2.0.H.264-GRP",
        ],
    ),
    (
        "Audio: Atmos (undefined)",
        'R',
        &["Title.2020.2160p.WEB-DL.Atmos.H.265-GRP"],
        &[
            "Title.2020.2160p.BluRay.TrueHD.Atmos.7.1-GRP",
            "Title.2020.2160p.WEB-DL.DDP5.1.Atmos-GRP",
            "Title.2020.2160p.BluRay.DTS.Atmos-GRP",
        ],
    ),
];

fn run(suite_name: &str, app: &str, prefix: &str, source: ArrSourceApplication) {
    let Some(mut suite) = Suite::open(suite_name) else {
        return;
    };
    let catalogue = Catalogue::load();
    let formats: Vec<Value> = corpus(&format!("corpus/captured/{app}/config/customformat.json"));
    let tag = match source {
        ArrSourceApplication::Sonarr => 'S',
        ArrSourceApplication::Radarr => 'R',
    };
    let facet = facet(source);
    for (_, entry) in &catalogue.entries {
        let id = entry.id.as_str();
        if !id.starts_with(prefix) || !suite.wants(id) {
            continue;
        }
        let Some((path, fragment)) = entry.reference.split_once('#') else {
            continue;
        };
        if !path.ends_with("customformat.json") {
            continue;
        }
        let Some(format_id) = fragment
            .strip_prefix("id=")
            .and_then(|n| n.parse::<i64>().ok())
        else {
            continue;
        };
        let format = by_id(&formats, "id", format_id, "custom format");
        let name = format["name"].as_str().unwrap();
        let Some((_, _, positives, negatives)) = CASES
            .iter()
            .find(|(n, a, ..)| *n == name && (*a == 'B' || *a == tag))
        else {
            continue;
        };
        let paste = Value::from(vec![format.clone()]).to_string();
        let translation = match translate_one(source, &paste, 1) {
            Ok(t) => t,
            Err(why) => {
                suite.record(id, false, why);
                continue;
            }
        };
        if translation.formats[0].status != ArrFormatStatus::Translated {
            suite.record(
                id,
                false,
                format!("format disabled: {:?}", translation.formats[0].diagnostics),
            );
            continue;
        }
        let engine = match rules_engine(&translation) {
            Ok(e) => e,
            Err(why) => {
                suite.record(id, false, format!("rules do not compile: {why}"));
                continue;
            }
        };
        let mut evaluator = engine.evaluator();
        let mut wrong = Vec::new();
        for (titles, want) in [(positives, true), (negatives, false)] {
            for title in *titles {
                // Fired means the format's score entry is present.
                let parsed = parse_release_metadata(title);
                let input = release_input(
                    parsed.raw_title.clone(),
                    parsed.release_group.clone(),
                    vec![],
                    "",
                    facet,
                );
                match evaluator.evaluate(&input, facet) {
                    Ok(r) if r.entries.is_empty() != want => {}
                    Ok(_) => wrong.push(format!("`{title}`: arr {want}, scryer {}", !want)),
                    Err(e) => wrong.push(format!("`{title}`: {e}")),
                }
            }
        }
        let detail = if wrong.is_empty() {
            String::new()
        } else {
            wrong.join("; ")
        };
        suite.record(id, wrong.is_empty(), detail);
    }
    suite.finish();
}

#[test]
fn son_quality_cf_positive() {
    run(
        "scryer-application::parity_quality::son_quality_cf_positive",
        "sonarr",
        "SON-QUALITY-5",
        ArrSourceApplication::Sonarr,
    );
}

#[test]
fn rad_quality_cf_positive() {
    run(
        "scryer-application::parity_quality::rad_quality_cf_positive",
        "radarr",
        "RAD-QUALITY-5",
        ArrSourceApplication::Radarr,
    );
}
