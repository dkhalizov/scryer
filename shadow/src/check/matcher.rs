//! Pairs what the stack did with what the shadow did, per item and kind, and classes each
//! pair; also tells the qBittorrent view which stack torrent stands in for a Scryer grab.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use super::action::{Action, Facet, ItemKey, Kind, Side, Store};
use crate::gateway::qbit::AdoptionMap;

/// Ordered as the report lists one-sided rows: Missing before Extra.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Class {
    Match,
    Timing,
    Choice,
    Path,
    Missing,
    Extra,
    NotExercised,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pair {
    pub kind: Kind,
    pub item: ItemKey,
    pub stack: Option<Action>,
    pub shadow: Option<Action>,
    pub class: Class,
    pub tags: Vec<String>,
    /// UTC date of the later action: a pair straddling midnight is one row, on its later day.
    pub day: NaiveDate,
}

/// Tag of a row only the shadow side can produce (PlexRefresh).
const NO_STACK_SOURCE: &str = "no stack source";

/// Tag of a stack watchlist add whose title the shadow held before the request: its list
/// sees the title in the library and adds nothing.
const ALREADY_IN_SHADOW: &str = "already in shadow";

/// Tag of a one-sided stack delete of an item the shadow held no file for when the stack
/// deleted it (`detail.shadow_file` = `none`, set by `poll_scryer_deletes`): the shadow's rule
/// may agree, but there is nothing for it to delete.
const NO_SHADOW_FILE: &str = "no shadow file";

/// Tag of a one-sided stack delete the shadow's candidate lost to the stack
/// (`detail.raced`, set by `poll_scryer_deletes`): held by a playback hold before the stack
/// deleted, or cancelled for no match after it.
const RACED: &str = "raced";

/// Tag of a one-sided stack delete of a file the shadow imported itself
/// (`detail.shadow_file` = `own_import`): the real Plex never indexed it, so the shadow has
/// no watch facts to delete it by.
const SHADOW_IMPORTED: &str = "shadow-imported file";

/// Tags that keep a pair out of the totals (it is still listed). `failed`: a stack grab
/// whose download failed (`detail.failed`).
const UNCOUNTED: [&str; 8] = [
    "manual",
    "out of scope",
    NO_STACK_SOURCE,
    "failed",
    ALREADY_IN_SHADOW,
    NO_SHADOW_FILE,
    RACED,
    SHADOW_IMPORTED,
];

impl Pair {
    /// Whether the pair counts in the per-class totals: deletes never do (they have their
    /// own section), nor manual, out-of-scope or uncomparable ones.
    pub fn in_totals(&self) -> bool {
        self.kind != Kind::Delete && !self.tags.iter().any(|t| UNCOUNTED.contains(&t.as_str()))
    }

    /// Listed apart from the refusals in the report's Not exercised section: a row with no
    /// stack-side source to compare with.
    pub fn recorded_only(&self) -> bool {
        self.tags.iter().any(|t| t == NO_STACK_SOURCE)
    }
}

/// Divergences already decided in the ledger (`known.toml`): tagged, never hidden.
#[derive(Debug, Default, Deserialize)]
pub struct Known {
    #[serde(default)]
    known: Vec<KnownEntry>,
}

#[derive(Debug, Deserialize)]
struct KnownEntry {
    kind: Kind,
    class: Class,
    /// Starts with the D-entry id: `D109: ...`.
    note: String,
}

impl Known {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// The `known.toml` shipped in the crate.
    pub fn builtin() -> Self {
        Self::parse(include_str!("../../known.toml")).expect("known.toml parses")
    }
}

/// How far apart the two sides may act and still be the same action on time.
fn window(kind: Kind) -> Duration {
    Duration::hours(match kind {
        // plex-list polls every 6 h (not settable) and the list job ticks every 15 min,
        // Seerr's watchlist sync within minutes: one poll plus slack.
        Kind::WatchlistAdd => 7,
        Kind::PlexRefresh => 1,
        Kind::Grab => 12,
        Kind::Import | Kind::Upgrade | Kind::Rename | Kind::Unmonitor => 24,
        Kind::Delete | Kind::Subtitle => 48,
    })
}

/// Beyond this the two sides' actions are unrelated.
fn timing() -> Duration {
    Duration::days(7)
}

/// What two actions must share to pair: kind, facet, the title id (movies by tmdb, series by
/// tvdb, tmdb only when tvdb is unknown), season, episode. `None` when the item has no id:
/// such an action pairs with nothing. A watchlist add goes by tmdb first: Seerr always has
/// it, its tvdb may be missing.
type Key = (Kind, Facet, bool, u64, Option<u32>, Option<u32>);

fn key(a: &Action) -> Option<Key> {
    let i = &a.item;
    let tmdb_first = a.kind == Kind::WatchlistAdd && i.tmdb.is_some();
    let (tvdb, id) = match (i.facet, i.tvdb) {
        (Facet::Series, Some(t)) if !tmdb_first => (true, t),
        _ => (false, i.tmdb?),
    };
    Some((a.kind, i.facet, tvdb, id, i.season, i.episode))
}

fn hash(a: &Action) -> Option<String> {
    a.detail["hash"]
        .as_str()
        .filter(|h| !h.is_empty())
        .map(str::to_ascii_lowercase)
}

/// Same release: same hash, or same name. Different only when one of the two is known on
/// both sides and differs; with nothing to compare, the same.
fn same_release(s: &Action, h: &Action) -> bool {
    let name = |a: &Action| {
        a.detail["release"]
            .as_str()
            .map(|x| x.trim().to_lowercase())
    };
    let (hs, hh, ns, nh) = (hash(s), hash(h), name(s), name(h));
    let eq = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
    eq(&hs, &hh) || eq(&ns, &nh) || !(hs.is_some() && hh.is_some() || ns.is_some() && nh.is_some())
}

/// The library-relative tail of the action's path: show/season/file, movie folder/file.
/// ponytail: the matcher knows neither side's root, so a series without season folders also
/// compares the root folder's own name; pass the roots in if that ever shows as Path noise.
fn rel(a: &Action) -> Option<String> {
    let n = if a.item.facet == Facet::Movie { 2 } else { 3 };
    let mut tail: Vec<&str> = a.detail["path"]
        .as_str()?
        .trim_end_matches('/')
        .rsplit('/')
        .take(n)
        .collect();
    tail.reverse();
    Some(tail.join("/"))
}

fn not_exercised(a: &Action) -> bool {
    a.detail["not_exercised"] == true
}

/// A stack grab whose download failed: it pairs with nothing, so a re-grab can.
fn failed(a: &Action) -> bool {
    a.side == Side::Stack && a.kind == Kind::Grab && a.detail["failed"] == true
}

/// The key of the season pack that holds this episode's grab.
fn season_key(k: Key) -> Key {
    (k.0, k.1, k.2, k.3, k.4, None)
}

fn tags(kind: Kind, class: Class, sides: [Option<&Action>; 2], known: &Known) -> Vec<String> {
    let mut t = Vec::new();
    if sides.iter().flatten().any(|a| a.manual) {
        t.push("manual".to_string());
    }
    if let Some(s) = sides[0]
        && kind == Kind::WatchlistAdd
        && s.detail["origin"] != "watchlist"
    {
        t.push("out of scope".to_string());
    }
    for e in &known.known {
        if e.kind == kind && e.class == class {
            t.push(format!(
                "known:{}",
                e.note.split(':').next().unwrap_or("").trim()
            ));
        }
    }
    t
}

fn both(s: &Action, h: &Action, known: &Known) -> Pair {
    let class = if not_exercised(h) {
        Class::NotExercised
    } else if s.kind == Kind::Grab && !same_release(s, h) {
        Class::Choice
    } else if matches!(s.kind, Kind::Import | Kind::Upgrade | Kind::Rename)
        && matches!((rel(s), rel(h)), (Some(a), Some(b)) if a != b)
    {
        Class::Path
    } else if (s.at - h.at).abs() <= window(s.kind) {
        Class::Match
    } else {
        Class::Timing
    };
    Pair {
        kind: s.kind,
        item: s.item,
        tags: tags(s.kind, class, [Some(s), Some(h)], known),
        day: s.at.max(h.at).date_naive(),
        stack: Some(s.clone()),
        shadow: Some(h.clone()),
        class,
    }
}

/// A one-sided row, or `None` while the other side may still act.
fn one(a: &Action, known: &Known, now: DateTime<Utc>) -> Option<Pair> {
    let shadow = a.side == Side::Shadow;
    let mut extra = Vec::new();
    if failed(a) {
        extra.push("failed".to_string());
    }
    if !shadow && a.kind == Kind::WatchlistAdd && a.detail["in_shadow"] == true {
        extra.push(ALREADY_IN_SHADOW.to_string());
    }
    if !shadow && a.kind == Kind::Delete {
        match a.detail["shadow_file"].as_str() {
            Some("none") => extra.push(NO_SHADOW_FILE.to_string()),
            Some("own_import") => extra.push(SHADOW_IMPORTED.to_string()),
            _ => {}
        }
    }
    if !shadow && a.kind == Kind::Delete && a.detail["raced"] == true {
        extra.push(RACED.to_string());
    }
    let class = if shadow && not_exercised(a) {
        Class::NotExercised
    } else if shadow && a.kind == Kind::PlexRefresh {
        // No stack-side source exists: listed, never Extra.
        extra.push(NO_STACK_SOURCE.to_string());
        Class::NotExercised
    } else if now - a.at <= window(a.kind) {
        // Deletes are listed at once, tagged while the other side may still act; anything
        // else waits out its window.
        if a.kind != Kind::Delete {
            return None;
        }
        extra.push("pending".to_string());
        if shadow { Class::Extra } else { Class::Missing }
    } else if shadow {
        Class::Extra
    } else {
        Class::Missing
    };
    let (stack, shadow_a) = if shadow {
        (None, Some(a))
    } else {
        (Some(a), None)
    };
    let mut t = tags(a.kind, class, [stack, shadow_a], known);
    t.extend(extra);
    Some(Pair {
        kind: a.kind,
        item: a.item,
        stack: stack.cloned(),
        shadow: shadow_a.cloned(),
        class,
        tags: t,
        day: a.at.date_naive(),
    })
}

/// Pairs each stack action with the closest shadow action of the same item and kind (one
/// to one, at most 7 days apart) and classes every pair and every leftover. Same item+kind:
/// a different release is Choice and a different final path is Path (whatever the gap), else
/// within the kind's window Match, beyond it Timing. A leftover is Missing (stack) or Extra
/// (shadow) once its window has passed; deletes at once. A refused shadow action is
/// NotExercised. A failed stack grab pairs with nothing. An episode grab left over pairs
/// with the other side's leftover season pack of its season (the closest; a pack serves
/// every such episode, one row each). Feed it about 7 days either side of the days shown,
/// then filter by `day`.
pub fn pair(actions: &[Action], known: &Known, now: DateTime<Utc>) -> Vec<Pair> {
    // A manual grab makes its import (same side, same hash) manual too: the import's own row
    // carries no such flag. ponytail: clones every action per call; carry by reference if the
    // report ever gets slow.
    let manual: HashSet<(Side, String)> = actions
        .iter()
        .filter(|a| a.kind == Kind::Grab && a.manual)
        .filter_map(|a| Some((a.side, hash(a)?)))
        .collect();
    let carried: Vec<Action> = actions
        .iter()
        .map(|a| {
            let mut a = a.clone();
            a.manual |= matches!(a.kind, Kind::Import | Kind::Upgrade)
                && hash(&a).is_some_and(|h| manual.contains(&(a.side, h)));
            a
        })
        .collect();
    let actions = &carried[..];
    let mut groups: HashMap<Key, [Vec<&Action>; 2]> = HashMap::new();
    let mut alone = Vec::new();
    for a in actions {
        match key(a).filter(|_| !failed(a)) {
            Some(k) => groups.entry(k).or_default()[(a.side == Side::Shadow) as usize].push(a),
            None => alone.push(a),
        }
    }
    let mut out = Vec::new();
    for [st, sh] in groups.values() {
        let mut edges: Vec<(i64, usize, usize)> = Vec::new();
        for (i, s) in st.iter().enumerate() {
            for (j, h) in sh.iter().enumerate() {
                let gap = (s.at - h.at).abs();
                if gap <= timing() {
                    edges.push((gap.num_milliseconds(), i, j));
                }
            }
        }
        edges.sort();
        let (mut used_s, mut used_h) = (vec![false; st.len()], vec![false; sh.len()]);
        for (_, i, j) in edges {
            if !used_s[i] && !used_h[j] {
                used_s[i] = true;
                used_h[j] = true;
                out.push(both(st[i], sh[j], known));
            }
        }
        let left = st.iter().zip(&used_s).chain(sh.iter().zip(&used_h));
        alone.extend(left.filter(|(_, u)| !**u).map(|(a, _)| *a));
    }
    let packs: Vec<&Action> = alone
        .iter()
        .copied()
        .filter(|a| a.kind == Kind::Grab && a.item.episode.is_none() && !failed(a))
        .collect();
    let mut used = vec![false; packs.len()];
    let mut rest = Vec::new();
    for a in alone {
        let k = key(a).filter(|_| a.kind == Kind::Grab && a.item.episode.is_some() && !failed(a));
        let best = k.and_then(|k| {
            packs
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.side != a.side
                        && key(p) == Some(season_key(k))
                        && (p.at - a.at).abs() <= timing()
                })
                .min_by_key(|(_, p)| (p.at - a.at).abs())
        });
        match best {
            Some((i, p)) => {
                used[i] = true;
                let (s, h) = if a.side == Side::Stack {
                    (a, *p)
                } else {
                    (*p, a)
                };
                let mut x = both(s, h, known);
                x.item = a.item;
                out.push(x);
            }
            None => rest.push(a),
        }
    }
    rest.retain(|a| {
        !packs
            .iter()
            .zip(&used)
            .any(|(p, u)| *u && std::ptr::eq(*p, *a))
    });
    out.extend(rest.into_iter().filter_map(|a| one(a, known, now)));
    let at = |p: &Pair| p.stack.iter().chain(&p.shadow).map(|a| a.at).max();
    let refs = |p: &Pair| {
        p.stack
            .iter()
            .chain(&p.shadow)
            .map(|a| a.source_ref.clone())
            .collect::<Vec<_>>()
    };
    out.sort_by_cached_key(|p| (at(p), p.class, refs(p)));
    out
}

impl Store {
    /// The stack's hash for Scryer's grab `scryer_hash`: the stack Grab the matcher pairs
    /// with it (a Choice, early or late, or the very same torrent); for an episode grab with no
    /// partner of its own, the closest live stack season pack of its season (it holds the
    /// episode; a stack episode never stands in for Scryer's pack). Several shadow rows may
    /// carry one hash (a multi-episode or multi-season grab): the first with such a partner.
    fn adopted(&self, scryer_hash: &str) -> Result<Option<String>> {
        let h = scryer_hash.to_ascii_lowercase();
        // ponytail: json_extract scans the whole actions table on every qBittorrent poll of
        // an unadopted torrent; add an indexed hash column if the table grows past ~100k.
        let mine: Vec<Action> = {
            let conn = self.conn.lock().unwrap();
            let mut st = conn.prepare(
                "SELECT json FROM actions WHERE json_extract(json, '$.side') = 'Shadow'
                   AND json_extract(json, '$.kind') = 'Grab'
                   AND lower(json_extract(json, '$.detail.hash')) = ?1 ORDER BY at_ms DESC, id DESC",
            )?;
            let rows = st.query_map([&h], |r| r.get::<_, String>(0))?;
            rows.map(|j| Ok(serde_json::from_str(&j?)?))
                .collect::<Result<_>>()?
        };
        for a in &mine {
            let Some(k) = key(a) else { continue };
            let (near, packs): (Vec<Action>, Vec<Action>) = self
                .range(a.at - timing(), a.at + timing() + Duration::milliseconds(1))?
                .into_iter()
                .filter(|x| {
                    key(x) == Some(k)
                        || a.item.episode.is_some()
                            && x.side == Side::Stack
                            && !failed(x)
                            && key(x) == Some(season_key(k))
                })
                .partition(|x| key(x) == Some(k));
            let stack = pair(&near, &Known::default(), a.at)
                .into_iter()
                .find(|p| {
                    p.shadow
                        .as_ref()
                        .is_some_and(|s| s.source_ref == a.source_ref)
                })
                .and_then(|p| p.stack)
                .or_else(|| packs.into_iter().min_by_key(|x| (x.at - a.at).abs()));
            if let Some(sh) = stack.as_ref().and_then(hash) {
                return Ok(Some(sh));
            }
        }
        Ok(None)
    }
}

impl AdoptionMap for Store {
    fn stack_hash_for(&self, scryer_hash: &str) -> Option<String> {
        self.adopted(scryer_hash).unwrap_or_else(|e| {
            eprintln!("adoption lookup failed: {e:#}");
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::action::Side;
    use serde_json::{Value, json};

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn ep(e: u32) -> ItemKey {
        ItemKey::series(Some(100), None, Some(1), Some(e))
    }

    fn act(side: Side, kind: Kind, item: ItemKey, at: &str, detail: Value) -> Action {
        Action {
            side,
            kind,
            item,
            at: t(at),
            source_ref: format!("{side:?}:{kind:?}:{at}:{detail}"),
            detail,
            manual: false,
        }
    }

    fn grab(side: Side, at: &str, hash: &str, release: &str) -> Action {
        act(
            side,
            Kind::Grab,
            ep(1),
            at,
            json!({ "hash": hash, "release": release }),
        )
    }

    fn only(p: Vec<Pair>) -> Pair {
        assert_eq!(p.len(), 1, "{p:#?}");
        p.into_iter().next().unwrap()
    }

    const NOW: &str = "2026-12-10T00:00:00Z";

    #[test]
    fn same_grab_in_window_is_match() {
        // The shadow's series key also carries tmdb; the stack's does not.
        let mut sh = grab(
            Side::Shadow,
            "2026-12-01T11:00:00Z",
            "aa",
            "Show.S01E01.1080p",
        );
        sh.item.tmdb = Some(9);
        let p = only(pair(
            &[
                grab(
                    Side::Stack,
                    "2026-12-01T10:00:00Z",
                    "aa",
                    "Show.S01E01.1080p",
                ),
                sh,
            ],
            &Known::default(),
            t(NOW),
        ));
        assert_eq!(p.class, Class::Match);
        assert!(p.stack.is_some() && p.shadow.is_some());
        assert!(p.in_totals());
    }

    #[test]
    fn different_release_is_choice() {
        let p = only(pair(
            &[
                grab(
                    Side::Stack,
                    "2026-12-01T10:00:00Z",
                    "aa",
                    "Show.S01E01.1080p.A",
                ),
                grab(
                    Side::Shadow,
                    "2026-12-01T09:00:00Z",
                    "bb",
                    "Show.S01E01.2160p.B",
                ),
            ],
            &Known::default(),
            t(NOW),
        ));
        assert_eq!(p.class, Class::Choice);
        // Without hashes (a grab the gateway did not fetch) the release names decide.
        let mut a = grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "X");
        let mut b = grab(Side::Shadow, "2026-12-01T10:00:00Z", "", "x");
        b.detail["hash"] = Value::Null;
        assert_eq!(
            only(pair(&[a.clone(), b.clone()], &Known::default(), t(NOW))).class,
            Class::Match
        );
        a.detail["release"] = "Y".into();
        assert_eq!(
            only(pair(&[a, b], &Known::default(), t(NOW))).class,
            Class::Choice
        );
    }

    #[test]
    fn different_import_path_is_path() {
        let imp = |side, path: &str| {
            act(
                side,
                Kind::Import,
                ep(1),
                "2026-12-01T10:00:00Z",
                json!({ "path": path }),
            )
        };
        let stack = imp(Side::Stack, "/tv/Show/Season 01/Show - S01E01.mkv");
        // Same place under another root: a match.
        let same = imp(
            Side::Shadow,
            "/shadow/media/tv/Show/Season 01/Show - S01E01.mkv",
        );
        let p = only(pair(&[stack.clone(), same], &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::Match);
        let other = imp(
            Side::Shadow,
            "/shadow/media/tv/Show/Season 01/Show.S01E01.mkv",
        );
        assert_eq!(
            only(pair(&[stack, other], &Known::default(), t(NOW))).class,
            Class::Path
        );
    }

    #[test]
    fn late_shadow_is_timing() {
        let p = only(pair(
            &[
                grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "R"),
                grab(Side::Shadow, "2026-12-03T10:00:00Z", "aa", "R"),
            ],
            &Known::default(),
            t(NOW),
        ));
        assert_eq!(p.class, Class::Timing);
        // Beyond 7 days the two are unrelated: one Missing, one Extra.
        let p = pair(
            &[
                grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "R"),
                grab(Side::Shadow, "2026-12-09T10:00:01Z", "aa", "R"),
            ],
            &Known::default(),
            t("2026-12-30T00:00:00Z"),
        );
        let classes: Vec<_> = p.iter().map(|p| p.class).collect();
        assert_eq!(classes, [Class::Missing, Class::Extra]);
    }

    #[test]
    fn stack_only_after_window_is_missing() {
        let imp = act(
            Side::Stack,
            Kind::Import,
            ep(1),
            "2026-12-01T10:00:00Z",
            json!({}),
        );
        assert!(
            pair(
                std::slice::from_ref(&imp),
                &Known::default(),
                t("2026-12-02T09:00:00Z")
            )
            .is_empty()
        );
        let p = only(pair(&[imp], &Known::default(), t("2026-12-02T11:00:00Z")));
        assert_eq!(p.class, Class::Missing);
        assert!(p.shadow.is_none());
        // Another episode's import is not a partner.
        let other = act(
            Side::Shadow,
            Kind::Import,
            ep(2),
            "2026-12-01T10:00:00Z",
            json!({}),
        );
        let p = pair(
            &[
                act(
                    Side::Stack,
                    Kind::Import,
                    ep(1),
                    "2026-12-01T10:00:00Z",
                    json!({}),
                ),
                other,
            ],
            &Known::default(),
            t(NOW),
        );
        let classes: Vec<_> = p.iter().map(|p| p.class).collect();
        assert_eq!(classes, [Class::Missing, Class::Extra]);
    }

    #[test]
    fn shadow_only_inside_window_not_reported() {
        let g = grab(Side::Shadow, "2026-12-01T10:00:00Z", "aa", "R");
        assert!(
            pair(
                std::slice::from_ref(&g),
                &Known::default(),
                t("2026-12-01T21:00:00Z")
            )
            .is_empty()
        );
        let p = only(pair(&[g], &Known::default(), t("2026-12-01T22:00:01Z")));
        assert_eq!(p.class, Class::Extra);
    }

    #[test]
    fn manual_tag_kept_out_of_totals() {
        let mut s = grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "R");
        s.manual = true;
        let p = only(pair(&[s], &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::Missing);
        assert!(p.tags.contains(&"manual".to_string()));
        assert!(!p.in_totals());
        // A Seerr request that is not the owner's watchlist is out of scope.
        let w = act(
            Side::Stack,
            Kind::WatchlistAdd,
            ItemKey::movie(Some(5)),
            "2026-12-01T10:00:00Z",
            json!({ "origin": "seerr_manual" }),
        );
        let p = only(pair(std::slice::from_ref(&w), &Known::default(), t(NOW)));
        assert!(p.tags.contains(&"out of scope".to_string()));
        assert!(!p.in_totals());
        let mut own = w;
        own.detail["origin"] = "watchlist".into();
        assert!(only(pair(&[own], &Known::default(), t(NOW))).in_totals());
        // Deletes are listed, never counted.
        let d = act(
            Side::Stack,
            Kind::Delete,
            ep(1),
            "2026-12-01T10:00:00Z",
            json!({}),
        );
        assert!(!only(pair(&[d], &Known::default(), t(NOW))).in_totals());
    }

    #[test]
    fn manual_grab_tag_carries_to_its_import() {
        let mut g = grab(Side::Stack, "2026-12-01T10:00:00Z", "AA", "R");
        g.manual = true;
        let imp = |side, hash: &str| {
            act(
                side,
                Kind::Import,
                ep(1),
                "2026-12-01T10:30:00Z",
                json!({ "hash": hash }),
            )
        };
        let p = pair(
            &[g.clone(), imp(Side::Stack, "aa")],
            &Known::default(),
            t(NOW),
        );
        let i = p.iter().find(|p| p.kind == Kind::Import).unwrap();
        assert_eq!(i.class, Class::Missing);
        assert!(i.tags.contains(&"manual".to_string()) && !i.in_totals());
        // Another hash, or the other side's import of that hash, is not the manual grab's.
        for other in [imp(Side::Stack, "bb"), imp(Side::Shadow, "aa")] {
            let p = pair(&[g.clone(), other], &Known::default(), t(NOW));
            let i = p.iter().find(|p| p.kind == Kind::Import).unwrap();
            assert!(i.tags.is_empty(), "{i:#?}");
        }
    }

    #[test]
    fn known_entry_tags_pair() {
        let known = Known::parse(
            r#"
            [[known]]
            kind = "WatchlistAdd"
            class = "Timing"
            note = "D109: Scryer polls the watchlist faster"
            "#,
        )
        .unwrap();
        let w = |side, at: &str| {
            act(
                side,
                Kind::WatchlistAdd,
                ItemKey::movie(Some(5)),
                at,
                json!({ "origin": "watchlist" }),
            )
        };
        let p = only(pair(
            &[
                w(Side::Stack, "2026-12-01T10:00:00Z"),
                w(Side::Shadow, "2026-12-01T18:00:00Z"),
            ],
            &known,
            t(NOW),
        ));
        assert_eq!(p.class, Class::Timing);
        assert_eq!(p.tags, ["known:D109"]);
        // Another class of the same kind is not tagged.
        let p = only(pair(
            &[
                w(Side::Stack, "2026-12-01T10:30:00Z"),
                w(Side::Shadow, "2026-12-01T10:00:00Z"),
            ],
            &known,
            t(NOW),
        ));
        assert_eq!(p.class, Class::Match);
        assert!(p.tags.is_empty());
        // The shipped file parses and carries the watchlist (D134) and RSS (D109) entries.
        let builtin = Known::builtin();
        let notes: Vec<&str> = builtin.known.iter().map(|e| &e.note[..4]).collect();
        assert_eq!(notes, ["D134", "D109"]);
    }

    #[test]
    fn watchlist_add_pairs_across_one_list_poll() {
        // Seerr keeps the series' tmdb but may lack its tvdb; the shadow title has both.
        let s = act(
            Side::Stack,
            Kind::WatchlistAdd,
            ItemKey::series(None, Some(11), None, None),
            "2026-12-01T10:00:00Z",
            json!({ "origin": "watchlist" }),
        );
        let h = act(
            Side::Shadow,
            Kind::WatchlistAdd,
            ItemKey::series(Some(22), Some(11), None, None),
            "2026-12-01T16:15:00Z",
            json!({ "origin": "list" }),
        );
        // The plex-list plugin polls every 6 h, the list job ticks every 15 min.
        let p = only(pair(&[s.clone(), h], &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::Match);
        // A lone stack add waits out one poll before it is Missing.
        assert!(
            pair(
                std::slice::from_ref(&s),
                &Known::default(),
                t("2026-12-01T16:30:00Z")
            )
            .is_empty()
        );
        let p = only(pair(&[s], &Known::default(), t("2026-12-01T17:01:00Z")));
        assert_eq!(p.class, Class::Missing);
    }

    #[test]
    fn watchlist_add_already_in_shadow_is_not_counted() {
        let w = act(
            Side::Stack,
            Kind::WatchlistAdd,
            ItemKey::movie(Some(5)),
            "2026-12-01T10:00:00Z",
            json!({ "origin": "watchlist", "in_shadow": true }),
        );
        let p = only(pair(std::slice::from_ref(&w), &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::Missing);
        assert!(p.tags.contains(&"already in shadow".to_string()));
        assert!(!p.in_totals());
        // Paired, the flag changes nothing.
        let mut h = w.clone();
        h.side = Side::Shadow;
        h.source_ref = "list".into();
        let p = only(pair(&[w, h], &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::Match);
        assert!(p.tags.is_empty());
    }

    #[test]
    fn pair_across_midnight_reports_on_later_day() {
        let p = only(pair(
            &[
                grab(Side::Shadow, "2026-12-01T23:50:00Z", "aa", "R"),
                grab(Side::Stack, "2026-12-02T00:20:00Z", "aa", "R"),
            ],
            &Known::default(),
            t(NOW),
        ));
        assert_eq!(p.class, Class::Match);
        assert_eq!(p.day, NaiveDate::from_ymd_opt(2026, 12, 2).unwrap());
        // Arr history in another offset still lands on the UTC day.
        let mut s = grab(Side::Stack, "2026-12-02T01:20:00+02:00", "aa", "R");
        s.source_ref = "x".into();
        let p = only(pair(
            &[grab(Side::Shadow, "2026-12-01T22:50:00Z", "aa", "R"), s],
            &Known::default(),
            t(NOW),
        ));
        assert_eq!(p.day, NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
    }

    #[test]
    fn refused_and_plex_refresh_are_not_exercised() {
        let mut sh = act(
            Side::Shadow,
            Kind::Import,
            ep(1),
            "2026-12-09T23:00:00Z",
            json!({}),
        );
        sh.detail["not_exercised"] = true.into();
        // Reported at once, window or not.
        let p = only(pair(&[sh.clone()], &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::NotExercised);
        let st = act(
            Side::Stack,
            Kind::Import,
            ep(1),
            "2026-12-09T22:00:00Z",
            json!({}),
        );
        assert_eq!(
            only(pair(&[st, sh.clone()], &Known::default(), t(NOW))).class,
            Class::NotExercised
        );
        // PlexRefresh has no stack source: listed, never Extra, never counted.
        let r = act(
            Side::Shadow,
            Kind::PlexRefresh,
            ep(1),
            "2026-12-09T23:59:00Z",
            json!({}),
        );
        let p = only(pair(&[r], &Known::default(), t(NOW)));
        assert_eq!(p.class, Class::NotExercised);
        assert!(!p.in_totals());
        // and it goes to the report's recorded-only list, not among the refusals
        assert!(p.recorded_only());
        let sh = only(pair(&[sh], &Known::default(), t(NOW)));
        assert!(!sh.recorded_only());
    }

    #[test]
    fn idless_repeats_and_deletes() {
        let k = Known::default();
        // Items without ids never pair, with each other or anything else.
        let none = ItemKey::series(None, None, Some(1), Some(1));
        let a = act(
            Side::Stack,
            Kind::Import,
            none,
            "2026-12-01T10:00:00Z",
            json!({}),
        );
        let b = act(
            Side::Shadow,
            Kind::Import,
            none,
            "2026-12-01T10:00:00Z",
            json!({}),
        );
        let classes: Vec<_> = pair(&[a, b], &k, t(NOW)).iter().map(|p| p.class).collect();
        assert_eq!(classes, [Class::Missing, Class::Extra]);
        // Two stack grabs, one shadow grab: the closest pairs, the other is Missing.
        let p = pair(
            &[
                grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "R"),
                grab(Side::Stack, "2026-12-01T01:00:00Z", "aa", "R"),
                grab(Side::Shadow, "2026-12-01T09:00:00Z", "aa", "R"),
            ],
            &k,
            t(NOW),
        );
        assert_eq!(p.len(), 2);
        assert_eq!(
            (p[0].class, p[0].stack.as_ref().unwrap().at),
            (Class::Missing, t("2026-12-01T01:00:00Z"))
        );
        assert_eq!(
            (p[1].class, p[1].stack.as_ref().unwrap().at),
            (Class::Match, t("2026-12-01T10:00:00Z"))
        );
        // Same hash under another name, or another hash under the same name: one release.
        let s = grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "Name.A");
        let h = grab(Side::Shadow, "2026-12-01T10:00:00Z", "aa", "Name.B");
        assert_eq!(only(pair(&[s.clone(), h], &k, t(NOW))).class, Class::Match);
        let h = grab(Side::Shadow, "2026-12-01T10:00:00Z", "bb", "name.a ");
        assert_eq!(only(pair(&[s, h], &k, t(NOW))).class, Class::Match);
        // A one-sided delete is listed at once, inside its 48h window.
        let d = act(
            Side::Shadow,
            Kind::Delete,
            ep(1),
            "2026-12-09T23:00:00Z",
            json!({}),
        );
        let p = only(pair(std::slice::from_ref(&d), &k, t(NOW)));
        assert_eq!(
            (p.class, p.tags.as_slice()),
            (Class::Extra, ["pending".to_string()].as_slice())
        );
        assert!(
            only(pair(&[d], &k, t("2026-12-12T00:00:00Z")))
                .tags
                .is_empty()
        );
        // A different release stays a Choice however late the other side grabs.
        let p = only(pair(
            &[
                grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "A"),
                grab(Side::Shadow, "2026-12-03T10:00:00Z", "bb", "B"),
            ],
            &k,
            t(NOW),
        ));
        assert_eq!(p.class, Class::Choice);
    }

    fn season(n: u32) -> ItemKey {
        ItemKey::series(Some(100), None, Some(n), None)
    }

    #[test]
    fn season_pack_stands_in_for_episode_grabs() {
        let k = Known::default();
        let at = "2026-12-01T10:00:00Z";
        let pack = act(
            Side::Stack,
            Kind::Grab,
            season(1),
            at,
            json!({ "hash": "aa" }),
        );
        let e3 = act(Side::Shadow, Kind::Grab, ep(3), at, json!({ "hash": "bb" }));
        let e4 = act(Side::Shadow, Kind::Grab, ep(4), at, json!({ "hash": "cc" }));
        // A Choice per episode Scryer took on its own; the pack is not Missing.
        let mut p: Vec<_> = pair(&[pack.clone(), e3.clone(), e4], &k, t(NOW))
            .into_iter()
            .map(|p| (p.item.episode, p.class, p.stack.map(|s| s.source_ref)))
            .collect();
        p.sort();
        let r = Some(pack.source_ref.clone());
        assert_eq!(
            p,
            [
                (Some(3), Class::Choice, r.clone()),
                (Some(4), Class::Choice, r)
            ]
        );
        // and the other way round: Scryer's pack, the stack's episode
        let st3 = act(Side::Stack, Kind::Grab, ep(3), at, json!({ "hash": "dd" }));
        let sh_pack = act(
            Side::Shadow,
            Kind::Grab,
            season(1),
            at,
            json!({ "hash": "ee" }),
        );
        let p = only(pair(&[st3.clone(), sh_pack.clone()], &k, t(NOW)));
        assert_eq!((p.class, p.item), (Class::Choice, ep(3)));
        // Adoption: the stack's pack holds Scryer's episode,
        let store = Store::memory().unwrap();
        store.insert_many(&[pack.clone(), e3.clone()]).unwrap();
        assert_eq!(store.stack_hash_for("bb").as_deref(), Some("aa"));
        // even when it is paired with Scryer's own pack of that season.
        let mine = act(
            Side::Shadow,
            Kind::Grab,
            season(1),
            at,
            json!({ "hash": "ff" }),
        );
        store.insert_many(&[mine]).unwrap();
        assert_eq!(store.stack_hash_for("bb").as_deref(), Some("aa"));
        assert_eq!(store.stack_hash_for("ff").as_deref(), Some("aa"));
        // A stack episode torrent never stands in for Scryer's pack.
        let rev = Store::memory().unwrap();
        rev.insert_many(&[st3, sh_pack]).unwrap();
        assert_eq!(rev.stack_hash_for("ee"), None);
        // Another season's pack, or a failed one, holds nothing.
        let mut other = pack.clone();
        other.item = season(2);
        let mut dead = pack;
        dead.detail["failed"] = true.into();
        for p in [other, dead] {
            let s = Store::memory().unwrap();
            s.insert_many(&[p, e3.clone()]).unwrap();
            assert_eq!(s.stack_hash_for("bb"), None);
        }
    }

    #[test]
    fn failed_stack_grab_gives_way_to_regrab() {
        let k = Known::default();
        let mut a = grab(Side::Stack, "2026-12-01T10:00:00Z", "aa", "A");
        a.detail["failed"] = true.into();
        let b = grab(Side::Stack, "2026-12-01T11:00:00Z", "bb", "B");
        let c = grab(Side::Shadow, "2026-12-01T10:10:00Z", "cc", "C");
        let p = pair(&[a.clone(), b.clone(), c.clone()], &k, t(NOW));
        assert_eq!(p.len(), 2, "{p:#?}");
        let live = p.iter().find(|p| p.shadow.is_some()).unwrap();
        assert_eq!((live.class, live.stack.as_ref()), (Class::Choice, Some(&b)));
        // The failed grab is listed on its own, tagged and out of the totals.
        let dead = p.iter().find(|p| p.shadow.is_none()).unwrap();
        assert_eq!(
            (dead.class, dead.stack.as_ref()),
            (Class::Missing, Some(&a))
        );
        assert!(dead.tags.contains(&"failed".to_string()) && !dead.in_totals());
        let store = Store::memory().unwrap();
        store.insert_many(&[a.clone(), b, c.clone()]).unwrap();
        assert_eq!(store.stack_hash_for("cc").as_deref(), Some("bb"));
        // No re-grab: nothing to adopt.
        let solo = Store::memory().unwrap();
        solo.insert_many(&[a.clone(), c.clone()]).unwrap();
        assert_eq!(solo.stack_hash_for("cc"), None);
        // A failed episode grab gives way to a live pack of its season.
        let pack = act(
            Side::Stack,
            Kind::Grab,
            season(1),
            "2026-12-01T12:00:00Z",
            json!({ "hash": "pp" }),
        );
        let with_pack = Store::memory().unwrap();
        with_pack.insert_many(&[a, pack, c]).unwrap();
        assert_eq!(with_pack.stack_hash_for("cc").as_deref(), Some("pp"));
    }

    #[test]
    fn adoption_map_from_choice_pair() {
        let store = Store::memory().unwrap();
        let other_ep = act(
            Side::Stack,
            Kind::Grab,
            ep(2),
            "2026-12-01T10:00:00Z",
            json!({ "hash": "cc", "release": "E2" }),
        );
        store
            .insert_many(&[
                grab(Side::Stack, "2026-12-01T10:00:00Z", "aaaa", "A"),
                grab(Side::Shadow, "2026-12-01T09:00:00Z", "BBBB", "B"),
                other_ep,
                // Scryer's grab of episode 3 has no stack partner yet.
                act(
                    Side::Shadow,
                    Kind::Grab,
                    ep(3),
                    "2026-12-01T09:00:00Z",
                    json!({ "hash": "dd" }),
                ),
            ])
            .unwrap();
        assert_eq!(store.stack_hash_for("bbbb").as_deref(), Some("aaaa"));
        assert_eq!(store.stack_hash_for("dd"), None);
        assert_eq!(store.stack_hash_for("ee"), None);
        // The same torrent on both sides is its own stand-in (the qBittorrent view hides it
        // once the stack removes it).
        let same = Store::memory().unwrap();
        same.insert_many(&[
            grab(Side::Stack, "2026-12-01T10:00:00Z", "ff", "F"),
            grab(Side::Shadow, "2026-12-01T09:00:00Z", "ff", "F"),
        ])
        .unwrap();
        assert_eq!(same.stack_hash_for("ff").as_deref(), Some("ff"));
        // The stack grab may come days later (Scryer is often first): still adopted.
        let late = Store::memory().unwrap();
        let mut s = grab(Side::Stack, "2026-12-04T10:00:00Z", "aaaa", "A");
        s.item = ep(3);
        late.insert_many(&[
            s,
            act(
                Side::Shadow,
                Kind::Grab,
                ep(3),
                "2026-12-01T09:00:00Z",
                json!({ "hash": "dd" }),
            ),
        ])
        .unwrap();
        assert_eq!(late.stack_hash_for("dd").as_deref(), Some("aaaa"));
    }
}
