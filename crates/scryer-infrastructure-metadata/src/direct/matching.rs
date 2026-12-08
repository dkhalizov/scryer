//! The auto-match rule: which search hit a library scan may adopt without asking.
//!
//! The scan takes `results[0]` when it is `auto_match_safe`, so a false "safe"
//! adopts the wrong title. The rule is deliberately narrow.

use scryer_application::MetadataSearchItem;
use scryer_domain::ExternalId;
use scryer_domain::title_spelling::title_lookup_form;

use super::DirectId;
use super::ids::stamp_identity;

/// Only this many leading candidates count, for name matches and for safety.
const TOP: usize = 10;

pub(crate) struct Candidate {
    pub id: DirectId,
    pub name: String,
    pub other_names: Vec<String>,
    pub year: Option<i32>,
    pub popularity: f64,
    pub primary_source: &'static str,
    /// Some only for a tag-2 series; becomes the item's `tvdb_id` string.
    pub tvdb_id: Option<i64>,
    pub external_ids: Vec<ExternalId>,
}

#[derive(Clone, Copy)]
pub(crate) enum MatchKind {
    Movie,
    Series,
}

#[allow(clippy::too_many_arguments)]
fn item(
    id: DirectId,
    name: String,
    year: Option<i32>,
    primary_source: &str,
    tvdb_id: Option<i64>,
    mut external_ids: Vec<ExternalId>,
    signals: Vec<String>,
    safe: bool,
) -> MetadataSearchItem {
    let mut smg_id = None;
    stamp_identity(id, &mut smg_id, &mut external_ids);
    MetadataSearchItem {
        tvdb_id: tvdb_id.map(|id| id.to_string()).unwrap_or_default(),
        smg_id,
        primary_source: Some(primary_source.to_string()),
        external_ids,
        name,
        year,
        auto_match_safe: safe,
        auto_match_signals: signals,
    }
}

/// Rule (design 3d, tightened): only the first 10 candidates count. A candidate is a name match when
/// title_lookup_form(query) equals the lookup form of `name` ("exact_title") or of any `other_names` ("alias_title").
/// With a query year: eligible when candidate year == year ("year"), or Movie and |diff| == 1 and no other top-10
/// candidate is a name match ("year_pm1"). Without a year: eligible when it is the only top-10 name match
/// ("unique_name"), or, for a series, any name match ("best_name").
/// fork (P77): the folder's name and year are authoritative, so eligible candidates no longer cancel each other
/// out. The safe one is the best contender (see `auto_match_contenders`): highest popularity, then the provider's
/// order; it carries "popularity" when it beat another contender. Output: safe first, then popularity descending (stable).
pub(crate) fn rank_for_auto_match(
    query: &str,
    year: Option<i32>,
    kind: MatchKind,
    candidates: Vec<Candidate>,
) -> Vec<MetadataSearchItem> {
    let (name_signals, year_signals) = match_signals(query, year, kind, &candidates);
    // fork (P77): pick one contender instead of refusing a tie.
    let contenders = contenders(&name_signals, &year_signals);
    let winner = contenders.iter().copied().min_by(|&left, &right| {
        candidates[right]
            .popularity
            .total_cmp(&candidates[left].popularity)
            .then(left.cmp(&right))
    });
    let tie_broken = contenders.len() > 1;

    let mut ranked = candidates
        .into_iter()
        .zip(name_signals.into_iter().zip(year_signals))
        .enumerate()
        .map(|(index, (candidate, (name, year_signal)))| {
            let safe = winner == Some(index);
            let signals = name
                .into_iter()
                .chain(year_signal.filter(|_| safe))
                .chain((safe && tie_broken).then_some("popularity"))
                .map(str::to_string)
                .collect();
            let popularity = candidate.popularity;
            let item = item(
                candidate.id,
                candidate.name,
                candidate.year,
                candidate.primary_source,
                candidate.tvdb_id,
                candidate.external_ids,
                signals,
                safe,
            );
            (popularity, item)
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|(left_popularity, left), (right_popularity, right)| {
        right
            .auto_match_safe
            .cmp(&left.auto_match_safe)
            .then(right_popularity.total_cmp(left_popularity))
    });
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// fork (P77): indices of the candidates the auto-match chooses among: the eligible ones, narrowed to exact titles
/// when any eligible one is exact. More than one means popularity decides.
pub(crate) fn auto_match_contenders(
    query: &str,
    year: Option<i32>,
    kind: MatchKind,
    candidates: &[Candidate],
) -> Vec<usize> {
    let (name_signals, year_signals) = match_signals(query, year, kind, candidates);
    contenders(&name_signals, &year_signals)
}

fn contenders(name_signals: &[Option<&str>], year_signals: &[Option<&str>]) -> Vec<usize> {
    let eligible = (0..year_signals.len())
        .filter(|&index| year_signals[index].is_some())
        .collect::<Vec<_>>();
    let exact = eligible
        .iter()
        .copied()
        .filter(|&index| name_signals[index] == Some("exact_title"))
        .collect::<Vec<_>>();
    if exact.is_empty() { eligible } else { exact }
}

/// Per candidate: its name signal and its eligibility signal (see `rank_for_auto_match`).
fn match_signals(
    query: &str,
    year: Option<i32>,
    kind: MatchKind,
    candidates: &[Candidate],
) -> (Vec<Option<&'static str>>, Vec<Option<&'static str>>) {
    let query_form = title_lookup_form(query);
    let name_signals = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            if index >= TOP || query_form.is_empty() {
                None
            } else if title_lookup_form(&candidate.name) == query_form {
                Some("exact_title")
            } else if candidate
                .other_names
                .iter()
                .any(|name| title_lookup_form(name) == query_form)
            {
                Some("alias_title")
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let name_matches = name_signals.iter().flatten().count();
    let year_signals = candidates
        .iter()
        .zip(&name_signals)
        .map(|(candidate, name)| {
            name.as_ref()?;
            match (year, candidate.year) {
                (Some(wanted), Some(got)) if got == wanted => Some("year"),
                (Some(wanted), Some(got))
                    if matches!(kind, MatchKind::Movie)
                        && (got - wanted).abs() == 1
                        && name_matches == 1 =>
                {
                    Some("year_pm1")
                }
                (None, _) if name_matches == 1 => Some("unique_name"),
                // fork (P77): a yearless series folder still names one of the shared-name series.
                (None, _) if matches!(kind, MatchKind::Series) => Some("best_name"),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    (name_signals, year_signals)
}

/// The single item for an id-carrying query: auto_match_safe true, signals ["external_id:<source>"].
pub(crate) fn external_id_match(
    id: DirectId,
    name: String,
    year: Option<i32>,
    source: &str,
    primary_source: &str,
    tvdb_id: Option<i64>,
    external_ids: Vec<ExternalId>,
) -> MetadataSearchItem {
    item(
        id,
        name,
        year,
        primary_source,
        tvdb_id,
        external_ids,
        vec![format!("external_id:{source}")],
        true,
    )
}

#[cfg(test)]
#[path = "matching_tests.rs"]
mod tests;
