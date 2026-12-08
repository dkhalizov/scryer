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
/// With a query year: safe when candidate year == year ("year"), or Movie and |diff| == 1 and no other top-10
/// candidate is a name match ("year_pm1"). Without a year: safe when it is the only top-10 name match ("unique_name").
/// If two or more candidates are safe, none is. Output: safe first, then popularity descending (stable).
pub(crate) fn rank_for_auto_match(
    query: &str,
    year: Option<i32>,
    kind: MatchKind,
    candidates: Vec<Candidate>,
) -> Vec<MetadataSearchItem> {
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
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    let only_one_safe = year_signals.iter().flatten().count() == 1;

    let mut ranked = candidates
        .into_iter()
        .zip(name_signals.into_iter().zip(year_signals))
        .map(|(candidate, (name, year_signal))| {
            let safe = only_one_safe && year_signal.is_some();
            let signals = name
                .into_iter()
                .chain(year_signal.filter(|_| safe))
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
