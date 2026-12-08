//! fork (P64): when two media requests name the same subject.

use crate::{ExternalId, MediaFacet, MonitorSelection};

/// fork (P64): whether two id sets (two requests, or a title and a request)
/// name the same subject. A row stored before the P64 review kept every id
/// its requester named, so sharing any id is no proof: a row listing another
/// title's IMDb id next to its own TMDB id would hold that title. The sets
/// match on the highest-precedence source both hold (movie: smg, tmdb, imdb,
/// tvdb; series and anime: smg, tvdb, tmdb, imdb), and only when they hold
/// the same values there: an extra value on that source (a row listing its
/// own TMDB id and another title's) is no match. Series tmdb/imdb ids count
/// only without a kind or kinded `series`, as
/// `series_title_ref_from_external_ids` reads them. Stored request ids carry
/// no kind (submit normalizes it away and the store has no kind column), so
/// only a title's ids are filtered by it. Not reflexive for a set with none
/// of these sources: callers keep the request itself.
pub fn request_ids_name_same_subject(
    facet: &MediaFacet,
    left: &[ExternalId],
    right: &[ExternalId],
) -> bool {
    let series = *facet != MediaFacet::Movie;
    for source in precedence(facet) {
        let left = source_values(left, source, series);
        let right = source_values(right, source, series);
        if left.is_empty() || right.is_empty() {
            continue;
        }
        return left == right;
    }
    false
}

/// fork (P64 review): the one id an unconfirmed request id set is kept by:
/// the first value on its highest-precedence source, as the title refs read
/// it. A requester's other ids are unproven, and a library title made from
/// them would hold other titles' ids. `None` when no ranked source is held.
pub fn request_deciding_id(facet: &MediaFacet, ids: &[ExternalId]) -> Option<ExternalId> {
    let series = *facet != MediaFacet::Movie;
    precedence(facet).into_iter().find_map(|source| {
        source_values(ids, source, series)
            .first()
            .map(|value| ExternalId::new(source, *value))
    })
}

/// fork (P69): whether approving a request settles `other`, a pending request
/// naming the same subject (`request_ids_name_same_subject`). Where both are
/// season-scoped (a selection with seasons), only when the approved one asks
/// for every season `other` does: approving season 3 must not settle another
/// requester's season 5, which then nobody monitors. Otherwise the subject
/// rule alone decides, as before.
pub fn request_seasons_cover(
    approved: Option<&MonitorSelection>,
    other: Option<&MonitorSelection>,
) -> bool {
    match (approved, other) {
        (Some(approved), Some(other))
            if !approved.seasons.is_empty() && !other.seasons.is_empty() =>
        {
            other
                .seasons
                .iter()
                .all(|season| approved.seasons.contains(season))
        }
        _ => true,
    }
}

fn precedence(facet: &MediaFacet) -> [&'static str; 4] {
    match facet {
        MediaFacet::Movie => ["smg", "tmdb", "imdb", "tvdb"],
        MediaFacet::Series | MediaFacet::Anime => ["smg", "tvdb", "tmdb", "imdb"],
    }
}

fn source_values<'a>(
    ids: &'a [ExternalId],
    source: &str,
    series: bool,
) -> std::collections::BTreeSet<&'a str> {
    let series_only = series && matches!(source, "tmdb" | "imdb");
    ids.iter()
        .filter(|id| {
            id.source.trim().eq_ignore_ascii_case(source)
                && (!series_only || id.normalized_kind().is_none_or(|kind| kind == "series"))
        })
        .map(|id| id.value.trim())
        .filter(|value| !value.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(pairs: &[(&str, &str)]) -> Vec<ExternalId> {
        pairs
            .iter()
            .map(|(source, value)| ExternalId::new(*source, *value))
            .collect()
    }

    #[test]
    fn the_highest_shared_source_decides() {
        let movie = MediaFacet::Movie;
        let series = MediaFacet::Series;
        // (facet, left, right, same subject)
        let cases: [(&MediaFacet, Vec<ExternalId>, Vec<ExternalId>, bool); 11] = [
            // A foreign imdb id next to the row's own tmdb id.
            (
                &movie,
                ids(&[("tmdb", "1"), ("imdb", "tt9")]),
                ids(&[("tmdb", "2"), ("imdb", "tt9")]),
                false,
            ),
            (
                &movie,
                ids(&[("tmdb", "1")]),
                ids(&[("tmdb", "1"), ("imdb", "tt9")]),
                true,
            ),
            // Movie imdb outranks tvdb.
            (
                &movie,
                ids(&[("tvdb", "1"), ("imdb", "tt9")]),
                ids(&[("tvdb", "2"), ("imdb", "tt9")]),
                true,
            ),
            (
                &movie,
                ids(&[("smg", "5"), ("tmdb", "1")]),
                ids(&[("smg", "6"), ("tmdb", "1")]),
                false,
            ),
            // A foreign tvdb id next to the row's own: series tvdb outranks imdb.
            (
                &series,
                ids(&[("tvdb", "1"), ("imdb", "tt9")]),
                ids(&[("tvdb", "2"), ("imdb", "tt9")]),
                false,
            ),
            (
                &series,
                ids(&[("TVDB", " 1 ")]),
                ids(&[("tvdb", "1")]),
                true,
            ),
            // An extra value on the deciding source is no match; the same values are.
            (
                &series,
                ids(&[("tvdb", "1"), ("tvdb", "2")]),
                ids(&[("tvdb", "2")]),
                false,
            ),
            (
                &movie,
                ids(&[("imdb", "tt1"), ("imdb", "tt2")]),
                ids(&[("imdb", "tt2"), ("imdb", "tt1")]),
                true,
            ),
            // A movie-kinded tmdb id is not the series' own (title ids only).
            (
                &series,
                vec![ExternalId::with_kind("tmdb", "movie", "7")],
                ids(&[("tmdb", "7")]),
                false,
            ),
            (
                &series,
                vec![ExternalId::with_kind("tmdb", "series", "7")],
                ids(&[("tmdb", "7")]),
                true,
            ),
            (&movie, ids(&[("plex", "1")]), ids(&[("plex", "1")]), false),
        ];
        for (index, (facet, left, right, expected)) in cases.iter().enumerate() {
            assert_eq!(
                request_ids_name_same_subject(facet, left, right),
                *expected,
                "case {index}"
            );
            assert_eq!(
                request_ids_name_same_subject(facet, right, left),
                *expected,
                "case {index} swapped"
            );
        }
    }

    // fork (P69): two season-scoped rows: the approved one covers the other
    // only when it asks for each of its seasons.
    #[test]
    fn an_approval_covers_a_season_scoped_row_only_when_it_holds_each_season() {
        let seasons = |seasons: &[i32]| MonitorSelection {
            seasons: seasons.to_vec(),
            series_movies: vec![],
        };
        // (approved, other, covers)
        let cases = [
            (Some(seasons(&[3])), Some(seasons(&[5])), false),
            (Some(seasons(&[2, 3])), Some(seasons(&[3, 4])), false),
            (Some(seasons(&[2, 3, 4])), Some(seasons(&[3, 4])), true),
            (None, Some(seasons(&[5])), true),
            (Some(seasons(&[3])), None, true),
            (Some(seasons(&[])), Some(seasons(&[5])), true),
        ];
        for (index, (approved, other, expected)) in cases.iter().enumerate() {
            assert_eq!(
                request_seasons_cover(approved.as_ref(), other.as_ref()),
                *expected,
                "case {index}"
            );
        }
    }

    #[test]
    fn an_unconfirmed_set_keeps_its_first_highest_precedence_id() {
        let cases: [(MediaFacet, Vec<ExternalId>, Option<(&str, &str)>); 4] = [
            (
                MediaFacet::Movie,
                ids(&[
                    ("imdb", "tt9"),
                    ("tmdb", "52"),
                    ("tmdb", "51"),
                    ("tvdb", "1"),
                ]),
                Some(("tmdb", "51")),
            ),
            (
                MediaFacet::Series,
                ids(&[("imdb", "tt9"), ("tmdb", "7"), ("tvdb", "2")]),
                Some(("tvdb", "2")),
            ),
            (
                MediaFacet::Movie,
                ids(&[("smg", "5"), ("tmdb", "1")]),
                Some(("smg", "5")),
            ),
            (MediaFacet::Movie, ids(&[("plex", "1")]), None),
        ];
        for (index, (facet, set, expected)) in cases.iter().enumerate() {
            assert_eq!(
                request_deciding_id(facet, set),
                expected.map(|(source, value)| ExternalId::new(source, value)),
                "case {index}"
            );
        }
    }
}
