//! Times one parse on invented names, or prints a digest of the whole analysis
//! of every line of a file, to prove that a faster parser answers the same:
//! `cargo run --release --example parse_bench [names.txt]`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

use scryer_release_parser::{
    ContextAlias, ContextEpisode, ContextFacetHint, ContextTitle, ReleaseParseContext,
    analyze_release_for_target,
};

const NAMES: [&str; 5] = [
    "Glass.Harbour.S03E07.The.Long.Tide.1080p.AMZN.WEB-DL.DDP5.1.H.264-LUMEN",
    "Copper Lantern (2021) (2160p BluRay x265 HEVC 10bit HDR DTS 5.1 Quill)",
    "[Moss-Subs] Paper Comet - 14 (1080p) [6AFFEF6B].mkv",
    "Orchard.Signal.S02.COMPLETE.720p.NF.WEBRip.x264-HOLLOW",
    "Медный Фонарь / Copper Lantern (2021) UHD BDRemux 2160p HDR10+ TrueHD Atmos 7.1",
];

fn context(raw: &str, facet_hint: ContextFacetHint, episodes: u32) -> ReleaseParseContext {
    let words = |from: usize, count: usize| {
        raw.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .skip(from)
            .take(count)
            .collect::<Vec<_>>()
            .join(" ")
    };
    ReleaseParseContext {
        facet_hint,
        title: ContextTitle { name: words(0, 2) },
        aliases: vec![
            ContextAlias { name: words(1, 2) },
            ContextAlias { name: words(0, 3) },
        ],
        known_years: vec![2021],
        imdb_ids: Vec::new(),
        episodes: (1..=episodes)
            .map(|number| ContextEpisode {
                season: Some(1 + number / 20),
                episode: Some(1 + number % 20),
                absolute_number: Some(number),
                air_date: None,
                title: Some(if number % 20 == 6 {
                    words(3, 3)
                } else {
                    format!("Chapter of the {number} Lamps")
                }),
                title_aliases: Vec::new(),
            })
            .collect(),
    }
}

fn contexts(raw: &str) -> [(&'static str, ReleaseParseContext); 4] {
    [
        ("unknown", context(raw, ContextFacetHint::Unknown, 0)),
        ("movie", context(raw, ContextFacetHint::Movie, 0)),
        ("series", context(raw, ContextFacetHint::Series, 100)),
        ("anime", context(raw, ContextFacetHint::Anime, 30)),
    ]
}

fn main() {
    if let Some(path) = std::env::args().nth(1) {
        for (line, raw) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
            for (name, target) in contexts(raw) {
                let analysis = analyze_release_for_target(raw, &target);
                let mut digest = DefaultHasher::new();
                format!("{analysis:?}").hash(&mut digest);
                println!("{line} {name} {:016x}", digest.finish());
            }
        }
        return;
    }
    for index in 0..4 {
        let targets = NAMES.map(|raw| (raw, contexts(raw)[index].clone()));
        let rounds = 200;
        let started = Instant::now();
        for _ in 0..rounds {
            for (raw, (_, target)) in &targets {
                std::hint::black_box(analyze_release_for_target(raw, target));
            }
        }
        let each = started.elapsed() / (rounds * NAMES.len() as u32);
        println!("{:8} {each:?} per parse", targets[0].1.0);
    }
}
