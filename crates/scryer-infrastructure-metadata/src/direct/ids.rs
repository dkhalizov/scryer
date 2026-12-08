//! Stateless synthetic SMG ids for titles served by the direct adapter.
//!
//! `smg_id = (tag << 40) | provider_id`. Every such id is above `i32::MAX`, so
//! it never collides with a real SMG title id (SMG's `Int` is 32-bit).

use scryer_domain::ExternalId;

use super::config::SeriesSource;

pub const SMG_ID_TAG_SHIFT: u32 = 40;

const PROVIDER_ID_MASK: i64 = (1 << SMG_ID_TAG_SHIFT) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DirectId {
    /// Tag 1: a TMDB movie id.
    TmdbMovie(i64),
    /// Tag 2: a series with a known TVDB id, in either series source.
    TvdbSeries(i64),
    /// Tag 3: a TMDB TV show with no TVDB id anywhere.
    TmdbSeries(i64),
}

impl DirectId {
    fn tag(self) -> i64 {
        match self {
            Self::TmdbMovie(_) => 1,
            Self::TvdbSeries(_) => 2,
            Self::TmdbSeries(_) => 3,
        }
    }

    pub fn provider_id(self) -> i64 {
        match self {
            Self::TmdbMovie(id) | Self::TvdbSeries(id) | Self::TmdbSeries(id) => id,
        }
    }

    pub fn encode(self) -> i64 {
        let tag = self.tag();
        (tag << SMG_ID_TAG_SHIFT) | self.provider_id()
    }

    /// `None` for a foreign (real SMG) id below 2^40, an unknown tag, or a
    /// non-positive provider id.
    pub fn decode(smg_id: i64) -> Option<Self> {
        if smg_id < (1 << SMG_ID_TAG_SHIFT) {
            return None;
        }
        let provider_id = smg_id & PROVIDER_ID_MASK;
        if provider_id <= 0 {
            return None;
        }
        match smg_id >> SMG_ID_TAG_SHIFT {
            1 => Some(Self::TmdbMovie(provider_id)),
            2 => Some(Self::TvdbSeries(provider_id)),
            3 => Some(Self::TmdbSeries(provider_id)),
            _ => None,
        }
    }
}

pub(crate) fn primary_source(id: DirectId, source: SeriesSource) -> &'static str {
    match (id, source) {
        (DirectId::TvdbSeries(_), SeriesSource::Tvdb) => "tvdb",
        _ => "tmdb",
    }
}

/// Sets `*smg_id = Some(id.encode())` and replaces any `smg` entry with `ExternalId::with_kind("smg", "title", ..)`.
pub(crate) fn stamp_identity(
    id: DirectId,
    smg_id: &mut Option<i64>,
    external_ids: &mut Vec<ExternalId>,
) {
    let encoded = id.encode();
    *smg_id = Some(encoded);
    external_ids.retain(|external_id| !external_id.source.trim().eq_ignore_ascii_case("smg"));
    external_ids.push(ExternalId::with_kind("smg", "title", encoded.to_string()));
}

#[cfg(test)]
#[path = "ids_tests.rs"]
mod tests;
