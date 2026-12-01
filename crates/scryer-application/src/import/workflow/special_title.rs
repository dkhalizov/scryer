//! fork (P58): Sonarr's special-episode title lookup
//! (`ParsingService.ParseSpecialEpisodeTitle` -> `EpisodeService.FindEpisodeByTitle`).
//! A release name that numbers no episode but carries the title of one of the
//! series' specials maps to that special (SON-TORRENT-0111).

use crate::{ParsedEpisodeMetadata, ParsedEpisodeReleaseType};
use scryer_domain::Episode;

/// Whether a parse leaves the episode open to a special-title lookup (Sonarr
/// `IsPossibleSpecialEpisode`): no episode at all, a special keyword with no
/// numbering, or a lone episode 0.
pub fn possible_special_episode(episode: Option<&ParsedEpisodeMetadata>) -> bool {
    let Some(episode) = episode else {
        return true;
    };
    let unnumbered = episode.episode_numbers.is_empty()
        && episode.absolute_episode.is_none()
        && episode.absolute_episode_numbers.is_empty()
        && episode.special_absolute_episode_numbers.is_empty()
        && episode.air_date.is_none()
        && !episode.full_season
        && episode.release_type != ParsedEpisodeReleaseType::SeasonPack;
    (episode.special_kind.is_some() && unnumbered) || episode.episode_numbers == [0]
}

/// The special (season 0) whose title the release name carries: the earliest
/// match, then the longest (Sonarr `FindEpisodeByTitle`). Sonarr matches a
/// plain substring; this matches whole words, so a short special title
/// ("Art") cannot claim a release through a longer word ("Party").
pub fn special_episode_by_title<'a>(
    release_title: &str,
    episodes: &'a [Episode],
) -> Option<&'a Episode> {
    let release = format!(" {} ", episode_title_key(release_title));
    episodes
        .iter()
        .filter(|episode| {
            episode
                .season_number
                .as_deref()
                .and_then(|season| season.trim().parse::<u32>().ok())
                == Some(0)
        })
        .filter_map(|episode| {
            let key = episode_title_key(episode.title.as_deref()?);
            if key.is_empty() {
                return None;
            }
            Some((release.find(&format!(" {key} "))?, key.len(), episode))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, _, episode)| episode)
}

/// `episode`, unless it is open to a special-title lookup and the release name
/// carries a special's title: then that special's numbering (S00Exx).
pub fn with_special_episode_title(
    episode: Option<ParsedEpisodeMetadata>,
    release_title: &str,
    episodes: &[Episode],
) -> Option<ParsedEpisodeMetadata> {
    if !possible_special_episode(episode.as_ref()) {
        return episode;
    }
    let Some(number) = special_episode_by_title(release_title, episodes).and_then(|special| {
        special
            .episode_number
            .as_deref()
            .and_then(|number| number.trim().parse::<u32>().ok())
    }) else {
        return episode;
    };
    Some(ParsedEpisodeMetadata {
        season: Some(0),
        season_numbers: vec![0],
        episode_numbers: vec![number],
        special_kind: episode.as_ref().and_then(|episode| episode.special_kind),
        release_type: ParsedEpisodeReleaseType::SingleEpisode,
        raw: episode.and_then(|episode| episode.raw),
        ..ParsedEpisodeMetadata::default()
    })
}

/// Sonarr `NormalizeEpisodeTitle`: the lookup form without its common words.
fn episode_title_key(value: &str) -> String {
    crate::app_usecase_rss::normalize_for_matching(value)
        .split_whitespace()
        .filter(|word| !matches!(*word, "a" | "an" | "the" | "and" | "or" | "of"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(id: &str, season: &str, number: &str, title: &str) -> Episode {
        Episode {
            id: id.to_string(),
            title_id: "title-1".to_string(),
            collection_id: None,
            episode_type: Default::default(),
            episode_number: Some(number.to_string()),
            season_number: Some(season.to_string()),
            episode_label: None,
            title: Some(title.to_string()),
            air_date: None,
            duration_seconds: None,
            has_multi_audio: false,
            has_subtitle: false,
            is_filler: false,
            is_recap: false,
            absolute_number: None,
            contiguous_absolute_number: None,
            overview: None,
            tvdb_id: None,
            tmdb_id: None,
            image_url: None,
            monitored: true,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn an_unnumbered_name_maps_to_the_special_it_names() {
        let episodes = vec![
            episode("s1e3", "1", "3", "The Harbor Reel"),
            episode("s0e2", "0", "2", "Inside the Lighthouse"),
            episode("s0e5", "0", "5", "The Harbor Reel"),
        ];
        let name = "Harbor Pals - The Harbor Reel 1080p WEB-DL";
        assert_eq!(special_episode_by_title(name, &episodes).map(|e| e.id.as_str()), Some("s0e5"));
        let mapped = with_special_episode_title(None, name, &episodes).expect("mapped");
        assert_eq!((mapped.season, mapped.episode_numbers), (Some(0), vec![5]));
        // whole words only, and nothing to match leaves the parse as it was
        assert!(special_episode_by_title("Harbor Pals Insidethe Lighthouse", &episodes).is_none());
        assert!(with_special_episode_title(None, "Harbor Pals Bloopers", &episodes).is_none());
    }

    #[test]
    fn a_numbered_episode_is_not_looked_up() {
        let episodes = vec![episode("s0e1", "0", "1", "Pilot")];
        let numbered = ParsedEpisodeMetadata {
            season: Some(1),
            episode_numbers: vec![1],
            ..ParsedEpisodeMetadata::default()
        };
        let kept = with_special_episode_title(Some(numbered.clone()), "Show S01E01 Pilot", &episodes);
        assert_eq!(kept, Some(numbered));
        // a lone episode 0 is open to the lookup (Sonarr IsPossibleSpecialEpisode)
        let zero = ParsedEpisodeMetadata {
            season: Some(1),
            episode_numbers: vec![0],
            ..ParsedEpisodeMetadata::default()
        };
        let mapped = with_special_episode_title(Some(zero), "Show S01E00 Pilot", &episodes);
        assert_eq!(mapped.map(|e| (e.season, e.episode_numbers)), Some((Some(0), vec![1])));
    }
}
