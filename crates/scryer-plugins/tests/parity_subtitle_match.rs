//! Parity net, area `subtitles` (parity/README.md): the match set a provider
//! candidate earns, which the host's plugin adapter builds.
//!
//! Suite `baz_hearing_impaired`: BAZ-SUBTITLES-0018 (reference source, no test
//! corpus). Bazarr's "don't prefer" calls the scorer with `hearing_impaired`
//! False (score.py:146), so of two otherwise equal subtitles the plain one gets
//! the `hearing_impaired` match and its weight of 1. Here the search sends
//! `hearing_impaired: Some(false)` (`scryer::parity_flow::subtitle_cycle`,
//! BAZ-SUBTITLES-0002) and `map_candidate_to_match` compares the flags.

use scryer_application::parse_release_metadata;
use scryer_application::subtitles::provider::{SubtitleMediaKind, SubtitleQuery};
use scryer_parity::Suite;
use scryer_plugin_sdk::SubtitlePluginCandidate;
use scryer_plugins::parity_seams::map_candidate_to_match;
use serde_json::json;

const RELEASE: &str = "Invented.Movie.2024.1080p.WEB-DL.H.264-FAKEGRP";

fn query(media_kind: SubtitleMediaKind) -> SubtitleQuery {
    let parsed = parse_release_metadata(RELEASE);
    SubtitleQuery {
        media_kind,
        facet: None,
        file_hash: None,
        imdb_id: None,
        series_imdb_id: None,
        title: "Invented Movie".into(),
        title_aliases: vec![],
        title_candidates: vec![],
        year: Some(2024),
        season: None,
        episode: None,
        absolute_episode: None,
        community_entry: None,
        external_ids: Default::default(),
        languages: vec!["eng".into()],
        release_group: parsed.release_group,
        source: Some("WEB".into()),
        video_codec: Some("H.264".into()),
        audio_codec: None,
        resolution: Some("1080p".into()),
        streaming_service: None,
        edition: None,
        hearing_impaired: Some(false),
        include_ai_translated: false,
        include_machine_translated: false,
    }
}

fn score(query: &SubtitleQuery, hearing_impaired: bool) -> i32 {
    let candidate = SubtitlePluginCandidate {
        provider_file_id: "1".into(),
        language: "eng".into(),
        release_info: Some(RELEASE.into()),
        hearing_impaired,
        forced: false,
        ai_translated: false,
        machine_translated: false,
        uploader: None,
        download_count: None,
        match_hints: vec![],
    };
    map_candidate_to_match("fake", query, candidate).score
}

#[test]
fn baz_hearing_impaired() {
    let Some(mut suite) =
        Suite::open("scryer-plugins::parity_subtitle_match::baz_hearing_impaired")
    else {
        return;
    };
    let lead = |kind| {
        let query = query(kind);
        score(&query, false) - score(&query, true)
    };
    suite.check(
        "BAZ-SUBTITLES-0018",
        json!({"movie": 1, "episode": 1}),
        json!({"movie": lead(SubtitleMediaKind::Movie), "episode": lead(SubtitleMediaKind::Episode)}),
    );
    suite.finish();
}
