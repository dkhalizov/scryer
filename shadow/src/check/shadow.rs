//! Shadow-side collectors: what the shadow Scryer did, from its own audit log (GraphQL),
//! its monitored flags, the shadowfs journal (`/events`) and the gateway's recordings.
//!
//! Scryer is reached through `Scryer`, which can only POST a constant `query` operation
//! to `/graphql` (a mutation cannot be sent through it: queries are `&'static str` and
//! must start with `query`). The key travels in the `Authorization` header only.
//!
//! Audit event types, from `DomainEventPayload` in `scryer-domain` (the payload is
//! `{"type": <snake_case>, "data": {...}}`, `eventType` is its upper-case name):
//!
//! | event type            | payload data used                                   | action                    |
//! |-----------------------|-----------------------------------------------------|---------------------------|
//! | RELEASE_GRABBED       | title, source_title, download_id, episode_ids,      | Grab                      |
//! |                       | release_facts (quality, scoring, indexer, size)     |                           |
//! | IMPORT_COMPLETED      | title, media_updates, dest_path, source_ref,        | Import, or Upgrade when   |
//! |                       | source_title, quality, episode_ids, upgrade         | `upgrade` is true         |
//! | MEDIA_FILE_UPGRADED   | (same import as IMPORT_COMPLETED, same import_id)   | none: would count twice   |
//! | MEDIA_FILE_RENAMED    | title, media_updates, episode_ids                   | Rename                    |
//! | MEDIA_FILE_DELETED    | title, media_updates, reason, episode_ids           | Delete (reason in detail; |
//! |                       |                                                     | purge reasons dropped)    |
//! | TITLE_DELETED         | title, deleted_paths                                | Delete of the whole title |
//! | SUBTITLE_DOWNLOADED   | title, subtitle_path, language, provider            | Subtitle                  |
//! | MEDIA_REQUEST_SUBMITTED | request_id, external_ids, facet                   | WatchlistAdd, only when   |
//! |                       | (the origin is on the request, not the event)       | the request is PERSONAL_LIST |
//! | LIST_TITLE_ADDED      | title, list (provider, list_name)                   | WatchlistAdd (a list that |
//! |                       |                                                     | adds titles directly)     |
//!
//! A personal list's events are on its owner's stream: `auditLog` shows them only to that
//! user's key, so the key must be the list owner's.
//!
//! `MEDIA_FILE_IMPORTED` is never emitted by the application (only read by views), so it
//! is not mapped. Anime facets are skipped (ignored fork-wide).

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::Http;
use super::action::{Action, Facet, ItemKey, Kind, Side, Store};
use crate::gateway::record::{Recorder, Service};
use crate::journal::{FsEvent, FsOp};

const PAGE: usize = 500;
const MAX_PAGES: usize = 100;
/// How long a record that cannot be tied to an item yet waits for the collector that
/// writes the item (the audit event may land a moment after the file operation).
const GRACE: Duration = Duration::minutes(10);
/// How far apart the two sides' Grabs of one release may be (also the dedupe window of a
/// retried fetch).
const GRAB_WINDOW: Duration = Duration::hours(12);

// ---- the shadow Scryer's GraphQL, read only ---------------------------------------------

pub struct Scryer {
    client: reqwest::Client,
    url: String,
    auth: HeaderValue,
}

impl Scryer {
    /// `key` is an API key of an admin user (`auditLog` needs ManageSystemSettings).
    pub fn new(base: &Url, key: &str) -> Result<Self> {
        let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| anyhow::anyhow!("the Scryer API key is not a valid header value"))?;
        auth.set_sensitive(true);
        Ok(Scryer {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(60))
                .build()?,
            url: format!("{}/graphql", base.as_str().trim_end_matches('/')),
            auth,
        })
    }

    /// POSTs a read-only operation and returns `data`. A 200 carrying `errors` is an
    /// error, never an empty answer.
    async fn query(&self, query: &'static str, variables: Value) -> Result<Value> {
        if !query.trim_start().starts_with("query") {
            bail!("only GraphQL queries may be sent to the shadow Scryer");
        }
        let res = self
            .client
            .post(&self.url)
            .header(AUTHORIZATION, self.auth.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(
                &json!({ "query": query, "variables": variables }),
            )?)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("POST /graphql: {}", e.without_url()))?;
        let status = res.status();
        if !status.is_success() {
            bail!("POST /graphql: HTTP {status}");
        }
        let bytes = res
            .bytes()
            .await
            .map_err(|e| anyhow::anyhow!("POST /graphql: {}", e.without_url()))?;
        let body: Value = serde_json::from_slice(&bytes).context("POST /graphql: decode")?;
        if let Some(errs) = body["errors"].as_array().filter(|e| !e.is_empty()) {
            bail!(
                "GraphQL error: {}",
                errs[0]["message"].as_str().unwrap_or("?")
            );
        }
        Ok(body["data"].clone())
    }
}

const AUDIT: &str = "query Audit($after: Long, $types: [DomainEventTypeValue!], $limit: Int) {
  auditLog(afterSequence: $after, eventTypes: $types, limit: $limit) {
    sequence occurredAt actorKind eventType payloadJson } }";
const REQUESTS: &str = "query Requests { mediaRequests { id origin { kind } } }";
const EPISODE: &str =
    "query Episode($id: ID!) { episodeById(id: $id) { seasonNumber episodeNumber } }";
const TITLES: &str = "query Titles($limit: Int, $offset: Int) {
  titles(limit: $limit, offset: $offset) { hasMore items { id facet monitored createdAt
    externalIds { source value } collections { collectionType collectionIndex monitored } } } }";
const TITLE_FILES: &str = "query TitleFiles($id: ID!) {
  title(id: $id) { facet externalIds { source value } mediaFiles { episodeId } } }";

/// The event types the collector asks for: the job, queue and scan noise never counts
/// against the 500-row page.
const AUDIT_TYPES: [&str; 9] = [
    "RELEASE_GRABBED",
    "IMPORT_COMPLETED",
    "MEDIA_FILE_RENAMED",
    "MEDIA_FILE_DELETED",
    "TITLE_DELETED",
    "SUBTITLE_DOWNLOADED",
    "MEDIA_REQUEST_SUBMITTED",
    "LIST_TITLE_ADDED",
    // Not mapped (see the table), asked for so the cursor passes it.
    "MEDIA_FILE_UPGRADED",
];

// ---- names and paths --------------------------------------------------------------------

fn tokens(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect()
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `S01`, `S01E02` (also `S01E02E03`), `1x02`: (season, episode).
fn sxe(tok: &str) -> Option<(u32, Option<u32>)> {
    let l = tok.to_ascii_lowercase();
    if let Some(r) = l.strip_prefix('s') {
        let d = r.bytes().take_while(u8::is_ascii_digit).count();
        if d == 0 || d > 3 {
            return None;
        }
        let season = r[..d].parse().ok()?;
        let e = &r[d..];
        if e.is_empty() {
            return Some((season, None));
        }
        let e = e.strip_prefix('e')?;
        let n = e.bytes().take_while(u8::is_ascii_digit).count();
        return (n > 0)
            .then(|| (season, e[..n].parse().ok()))
            .filter(|(_, e)| e.is_some());
    }
    let (a, b) = l.split_once('x')?;
    if !(all_digits(a) && all_digits(b) && a.len() <= 2) {
        return None;
    }
    Some((a.parse().ok()?, Some(b.parse().ok()?)))
}

fn is_year(t: &str) -> bool {
    t.len() == 4 && t.parse::<u32>().is_ok_and(|y| (1900..=2099).contains(&y))
}

pub struct Release {
    pub title: String,
    pub series: bool,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

/// Best effort over scene-style names (`Show.Name.2020.S01E02.1080p...`). A name with a
/// season/episode marker is a series; otherwise a movie whose title ends at the year.
pub fn parse_release(name: &str) -> Release {
    let toks = tokens(name);
    let mut series = false;
    let (mut season, mut episode) = (None, None);
    let marker = toks
        .iter()
        .enumerate()
        .find_map(|(i, t)| sxe(t).map(|x| (i, x)))
        // "Season 1" / "Сезон 1" in words, when there is no S01 token.
        .or_else(|| {
            toks.iter().enumerate().find_map(|(i, t)| {
                let w = t.to_lowercase();
                if i == 0 || (w != "season" && w != "сезон") {
                    return None;
                }
                let n = toks.get(i + 1).filter(|n| all_digits(n) && n.len() <= 3)?;
                Some((i, (n.parse().ok()?, None)))
            })
        });
    let end = if let Some((i, (s, e))) = marker {
        series = true;
        (season, episode) = (Some(s), e);
        i
    } else {
        toks.iter()
            .enumerate()
            .skip(1)
            .find(|(_, t)| is_year(t))
            .map_or(toks.len(), |(i, _)| i)
    };
    let mut head = &toks[..end];
    if series && head.len() > 1 && is_year(head[head.len() - 1]) {
        head = &head[..head.len() - 1];
    }
    Release {
        title: head.join(" "),
        series,
        season,
        episode,
    }
}

/// Season and episode of a library path: its file name, else a `Season 01` folder.
fn se_from_path(p: &str) -> (Option<u32>, Option<u32>) {
    let mut parts = p.rsplit('/');
    let file = parts.next().unwrap_or("");
    if let Some((s, e)) = tokens(file).into_iter().find_map(sxe) {
        return (Some(s), e);
    }
    let season = parts.next().and_then(|dir| {
        let t = tokens(dir);
        match t.as_slice() {
            [w, n] if w.eq_ignore_ascii_case("season") && all_digits(n) => n.parse().ok(),
            _ => None,
        }
    });
    (season, None)
}

/// Scryer sees `/shadow/media/...`; the shadowfs journal says `/media/...`.
fn vp(p: &str) -> &str {
    match p.strip_prefix("/shadow") {
        Some(r) if r.starts_with('/') => r,
        _ => p,
    }
}

fn under(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

fn num(v: &Value) -> Option<u64> {
    match v {
        Value::String(x) => x.parse().ok(),
        n => n.as_u64(),
    }
    .filter(|n| *n > 0)
}

fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str().filter(|x| !x.is_empty())
}

/// A title's external id of `src` (`tmdb`, `tvdb`) from its `externalIds`.
fn ext_id(x: &Value, src: &str) -> Option<u64> {
    x["externalIds"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| text(e, "source").is_some_and(|s| s.eq_ignore_ascii_case(src)))
        .and_then(|e| num(&e["value"]))
}

/// The title-level key of a GraphQL title (`facet`, `externalIds`); `None` for anime.
fn title_key(x: &Value) -> Option<ItemKey> {
    let movie = match text(x, "facet")?.to_ascii_lowercase().as_str() {
        "movie" => true,
        "series" => false,
        _ => return None,
    };
    Some(item_for(
        movie,
        ext_id(x, "tmdb"),
        ext_id(x, "tvdb"),
        (None, None),
    ))
}

fn item_for(
    movie: bool,
    tmdb: Option<u64>,
    tvdb: Option<u64>,
    se: (Option<u32>, Option<u32>),
) -> ItemKey {
    if movie {
        ItemKey::movie(tmdb)
    } else {
        ItemKey::series(tvdb, tmdb, se.0, se.1)
    }
}

/// `(movie?, tmdb, tvdb)` of a `TitleContextSnapshot`; `None` for anime and unknown facets.
fn snapshot(snap: &Value) -> Option<(bool, Option<u64>, Option<u64>)> {
    let movie = match text(snap, "facet")? {
        "movie" => true,
        "series" => false,
        _ => return None,
    };
    let ids = &snap["external_ids"];
    Some((movie, num(&ids["tmdb_id"]), num(&ids["tvdb_id"])))
}

// ---- audit log --------------------------------------------------------------------------

type Eps = HashMap<String, Option<(u32, u32)>>;

/// Season and episode numbers of Scryer episode ids, cached for the poll.
async fn resolve(c: &Scryer, cache: &mut Eps, ids: &Value) -> Result<Vec<(u32, u32)>> {
    let mut out = Vec::new();
    for id in ids
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !cache.contains_key(id) {
            let d = c.query(EPISODE, json!({ "id": id })).await?;
            let e = &d["episodeById"];
            let n = |k: &str| e[k].as_str().and_then(|x| x.trim().parse::<u32>().ok());
            cache.insert(id.to_string(), n("seasonNumber").zip(n("episodeNumber")));
        }
        if let Some(se) = cache[id] {
            out.push(se);
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

type Target = (Option<u32>, Option<u32>, Option<String>);

/// One target per episode the event names (the arrs write a row per episode), the file
/// path that belongs to it when there is one. Without episode ids the paths decide.
async fn targets(
    c: &Scryer,
    cache: &mut Eps,
    movie: bool,
    episode_ids: &Value,
    paths: &[String],
) -> Result<Vec<Target>> {
    if movie {
        return Ok(vec![(None, None, paths.first().cloned())]);
    }
    let eps = resolve(c, cache, episode_ids).await?;
    if eps.is_empty() {
        let mut t: Vec<Target> = paths
            .iter()
            .map(|p| {
                let (s, e) = se_from_path(p);
                (s, e, Some(p.clone()))
            })
            .collect();
        if t.is_empty() {
            t.push((None, None, None));
        }
        return Ok(t);
    }
    Ok(eps
        .into_iter()
        .map(|(s, e)| {
            let p = paths
                .iter()
                .find(|p| se_from_path(p) == (Some(s), Some(e)))
                .or(paths.first());
            (Some(s), Some(e), p.cloned())
        })
        .collect())
}

fn paths_of(d: &Value, deleted: bool) -> Vec<String> {
    let mut v: Vec<String> = d["media_updates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|u| (text(u, "update_type") == Some("deleted")) == deleted)
        .filter_map(|u| text(u, "path").map(str::to_string))
        .collect();
    if !deleted && v.is_empty() {
        v.extend(text(d, "dest_path").map(str::to_string));
    }
    v
}

async fn map_event(
    c: &Scryer,
    ev: &Value,
    personal: &HashSet<String>,
    cache: &mut Eps,
) -> Result<Vec<Action>> {
    let (Some(seq), Some(kind_name)) = (ev["sequence"].as_i64(), text(ev, "eventType")) else {
        return Ok(Vec::new());
    };
    let at: DateTime<Utc> =
        DateTime::parse_from_rfc3339(text(ev, "occurredAt").context("event without occurredAt")?)
            .context("bad occurredAt")?
            .with_timezone(&Utc);
    let user = text(ev, "actorKind").is_some_and(|k| k.eq_ignore_ascii_case("user"));
    let payload = match &ev["payloadJson"] {
        Value::String(s) => serde_json::from_str(s)?,
        v => v.clone(),
    };
    let d = &payload["data"];
    let mk = |i: usize, kind: Kind, item: ItemKey, detail: Value, manual: bool| Action {
        side: Side::Shadow,
        kind,
        item,
        at,
        source_ref: format!("scryer:{seq}:{i}"),
        detail,
        manual,
    };
    let mut out = Vec::new();
    match kind_name {
        "RELEASE_GRABBED" => {
            let Some((movie, tmdb, tvdb)) = snapshot(&d["title"]) else {
                return Ok(out);
            };
            let name = text(d, "source_title").unwrap_or("");
            let rel = parse_release(name);
            let facts = &d["release_facts"];
            let detail = json!({
                "release": text(d, "source_title"),
                "hash": text(d, "download_id").map(str::to_ascii_lowercase),
                "quality": facts["quality"],
                "cf_score": facts["scoring"]["candidate_score"],
                "indexer": facts["indexer"],
                "size": facts["size_bytes"],
                "protocol": facts["protocol"],
                "release_group": facts["release_group"],
                "provider": d["source_provider"],
            });
            // A season pack is one action per season (as the stack writes it), not one per
            // episode. A name with no episode marker that covers several episodes of a
            // season is a pack even without an `Sxx` token ("Season 1 Complete", a
            // tracker-style name); without episode ids the season comes from the name.
            let eps = if movie {
                Vec::new()
            } else {
                resolve(c, cache, &d["episode_ids"]).await?
            };
            let mut tg: Vec<Target> = Vec::new();
            for &(s, e) in &eps {
                let many = eps.iter().filter(|x| x.0 == s).count() > 1;
                let pack = rel.episode.is_none() && (rel.season.is_some() || many);
                let t = (Some(s), (!pack).then_some(e), None);
                if !tg.contains(&t) {
                    tg.push(t);
                }
            }
            if tg.is_empty() {
                tg.push(if movie {
                    (None, None, None)
                } else {
                    (rel.season, rel.episode, None)
                });
            }
            for (i, (s, e, _)) in tg.into_iter().enumerate() {
                out.push(mk(
                    i,
                    Kind::Grab,
                    item_for(movie, tmdb, tvdb, (s, e)),
                    detail.clone(),
                    user,
                ));
            }
        }
        "IMPORT_COMPLETED" | "MEDIA_FILE_RENAMED" | "MEDIA_FILE_DELETED" => {
            let Some((movie, tmdb, tvdb)) = snapshot(&d["title"]) else {
                return Ok(out);
            };
            let (kind, paths, detail) = match kind_name {
                "IMPORT_COMPLETED" => (
                    if d["upgrade"].as_bool() == Some(true) {
                        Kind::Upgrade
                    } else {
                        Kind::Import
                    },
                    paths_of(d, false),
                    json!({
                        "release": text(d, "source_title"),
                        "hash": text(d, "source_ref").map(str::to_ascii_lowercase),
                        "quality": d["quality"],
                    }),
                ),
                "MEDIA_FILE_RENAMED" => (Kind::Rename, paths_of(d, false), json!({})),
                _ => {
                    let reason = text(d, "reason").unwrap_or("");
                    // A purge empties the recycle bin of a file already reported deleted.
                    if reason.starts_with("recycle_bin_purged") {
                        return Ok(out);
                    }
                    let reason = match reason {
                        "upgrade_cleanup" => "Upgrade",
                        "missing_on_disk" => "MissingFromDisk",
                        _ => "Deleted",
                    };
                    (Kind::Delete, paths_of(d, true), json!({ "reason": reason }))
                }
            };
            for (i, (s, e, p)) in targets(c, cache, movie, &d["episode_ids"], &paths)
                .await?
                .into_iter()
                .enumerate()
            {
                let mut detail = detail.clone();
                detail["path"] = p.into();
                out.push(mk(
                    i,
                    kind,
                    item_for(movie, tmdb, tvdb, (s, e)),
                    detail,
                    user,
                ));
            }
        }
        "TITLE_DELETED" => {
            if let Some((movie, tmdb, tvdb)) = snapshot(&d["title"]) {
                out.push(mk(
                    0,
                    Kind::Delete,
                    item_for(movie, tmdb, tvdb, (None, None)),
                    json!({ "reason": "TitleDeleted", "files": d["deleted_paths"].as_array().map_or(0, Vec::len),
                        "paths": d["deleted_paths"] }),
                    user,
                ));
            }
        }
        "SUBTITLE_DOWNLOADED" => {
            if let Some((movie, tmdb, tvdb)) = snapshot(&d["title"]) {
                let p = text(d, "subtitle_path");
                out.push(mk(
                    0,
                    Kind::Subtitle,
                    item_for(movie, tmdb, tvdb, p.map_or((None, None), se_from_path)),
                    json!({ "language": d["language"], "provider": d["provider"], "path": p }),
                    user,
                ));
            }
        }
        "MEDIA_REQUEST_SUBMITTED" => {
            let rid = text(d, "request_id").unwrap_or("");
            if !personal.contains(rid) {
                return Ok(out);
            }
            let id_of = |src: &str| {
                d["external_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|x| text(x, "source").is_some_and(|s| s.eq_ignore_ascii_case(src)))
                    .and_then(|x| num(&x["value"]))
            };
            let item = match text(d, "facet") {
                Some("movie") => ItemKey::movie(id_of("tmdb")),
                Some("series") => ItemKey::series(id_of("tvdb"), id_of("tmdb"), None, None),
                _ => return Ok(out),
            };
            out.push(mk(
                0,
                Kind::WatchlistAdd,
                item,
                json!({ "origin": "watchlist", "request": rid }),
                false,
            ));
        }
        "LIST_TITLE_ADDED" => {
            if let Some((movie, tmdb, tvdb)) = snapshot(&d["title"]) {
                // The actor is the list's owner, not a hand-made add.
                out.push(mk(
                    0,
                    Kind::WatchlistAdd,
                    item_for(movie, tmdb, tvdb, (None, None)),
                    json!({ "origin": "list", "provider": d["list"]["provider"],
                        "list": d["list"]["list_name"] }),
                    false,
                ));
            }
        }
        _ => {}
    }
    Ok(out)
}

/// Audit events after `after_seq` as actions, and the new cursor (the highest sequence
/// seen, mapped or not). A transport or GraphQL error leaves the cursor where it was.
pub async fn poll_scryer_audit(c: &Scryer, after_seq: i64) -> Result<(Vec<Action>, i64)> {
    let mut events: Vec<Value> = Vec::new();
    let mut after = after_seq;
    for _ in 0..MAX_PAGES {
        let d = c
            .query(
                AUDIT,
                json!({ "after": after, "types": AUDIT_TYPES, "limit": PAGE }),
            )
            .await?;
        let page = d["auditLog"].as_array().cloned().unwrap_or_default();
        let n = page.len();
        let last = page.iter().filter_map(|e| e["sequence"].as_i64()).max();
        events.extend(page);
        match last {
            Some(l) if n >= PAGE && l > after => after = l,
            _ => break,
        }
    }
    events.sort_by_key(|e| e["sequence"].as_i64());
    let cursor = events
        .iter()
        .filter_map(|e| e["sequence"].as_i64())
        .max()
        .map_or(after_seq, |m| m.max(after_seq));
    // The origin of a request is on the request, not on its event.
    let mut personal = HashSet::new();
    if events
        .iter()
        .any(|e| text(e, "eventType") == Some("MEDIA_REQUEST_SUBMITTED"))
    {
        let d = c.query(REQUESTS, json!({})).await?;
        for r in d["mediaRequests"].as_array().into_iter().flatten() {
            if text(&r["origin"], "kind") == Some("PERSONAL_LIST") {
                personal.extend(text(r, "id").map(str::to_string));
            }
        }
    }
    let mut cache = Eps::new();
    let mut out = Vec::new();
    for e in &events {
        out.extend(map_event(c, e, &personal, &mut cache).await?);
    }
    Ok((out, cursor))
}

// ---- monitored flags --------------------------------------------------------------------

/// Unmonitor has no event: the monitored flags (titles and seasons) are snapshotted in
/// `store` (scope `shadow`) and a true -> false change is an action at `now`. The first
/// call only takes the snapshot. The same read flags the stack's watchlist adds of the
/// last 7 days whose title the shadow created before the request (`in_shadow`).
pub async fn poll_scryer_monitored(
    c: &Scryer,
    store: &Store,
    now: DateTime<Utc>,
) -> Result<Vec<Action>> {
    let mut keys: HashMap<String, ItemKey> = HashMap::new();
    let mut created: Vec<(ItemKey, DateTime<Utc>)> = Vec::new();
    let mut flags = Vec::new();
    for page in 0..MAX_PAGES {
        let d = c
            .query(TITLES, json!({ "limit": 1000, "offset": page * 1000 }))
            .await?;
        let t = &d["titles"];
        for x in t["items"].as_array().into_iter().flatten() {
            let ids = |src: &str| ext_id(x, src);
            let (Some(tid), Some(facet)) = (text(x, "id"), text(x, "facet")) else {
                continue;
            };
            let (tmdb, tvdb) = (ids("tmdb"), ids("tvdb"));
            let monitored = x["monitored"].as_bool().unwrap_or(false);
            let at = text(x, "createdAt").and_then(|t| DateTime::parse_from_rfc3339(t).ok());
            if facet.eq_ignore_ascii_case("movie") {
                flags.push((format!("t:{tid}"), monitored));
                keys.insert(format!("t:{tid}"), ItemKey::movie(tmdb));
                created.extend(at.map(|t| (ItemKey::movie(tmdb), t.with_timezone(&Utc))));
            } else if facet.eq_ignore_ascii_case("series") {
                flags.push((format!("t:{tid}"), monitored));
                let k = ItemKey::series(tvdb, tmdb, None, None);
                keys.insert(format!("t:{tid}"), k);
                created.extend(at.map(|t| (k, t.with_timezone(&Utc))));
                for col in x["collections"].as_array().into_iter().flatten() {
                    // Season 0 is stored as the `SPECIALS` collection (index "0").
                    let season = text(col, "collectionType")
                        .filter(|t| {
                            t.eq_ignore_ascii_case("season") || t.eq_ignore_ascii_case("specials")
                        })
                        .and_then(|_| text(col, "collectionIndex")?.parse::<u32>().ok());
                    if let Some(n) = season {
                        let key = format!("t:{tid}:{n}");
                        flags.push((key.clone(), col["monitored"].as_bool().unwrap_or(false)));
                        keys.insert(key, ItemKey::series(tvdb, tmdb, Some(n), None));
                    }
                }
            }
        }
        if t["hasMore"].as_bool() != Some(true) {
            break;
        }
    }
    // Same title: same facet and a shared tmdb or tvdb.
    let same = |a: &ItemKey, b: &ItemKey| {
        a.facet == b.facet
            && (a.tmdb.is_some() && a.tmdb == b.tmdb || a.tvdb.is_some() && a.tvdb == b.tvdb)
    };
    // ponytail: rereads 7 days of actions each pass; filter in SQL if the table grows large.
    for a in store.range(now - Duration::days(7), now + Duration::milliseconds(1))? {
        let had = a.side == Side::Stack
            && a.kind == Kind::WatchlistAdd
            && a.detail["in_shadow"] != true
            && created.iter().any(|(k, t)| *t < a.at && same(k, &a.item));
        if had {
            store.patch(&a.source_ref, |a| a.detail["in_shadow"] = true.into())?;
        }
    }
    Ok(store
        .swap_monitored("shadow", &flags)?
        .into_iter()
        .map(|k| Action {
            side: Side::Shadow,
            kind: Kind::Unmonitor,
            item: keys[&k],
            at: now,
            source_ref: format!("scryer-monitored:{k}:{}", now.timestamp_millis()),
            detail: json!({}),
            manual: false,
        })
        .collect())
}

// ---- the stack's deletes, seen from the shadow ------------------------------------------

/// What the shadow held of the stack delete `i` at the delete's time `at`, as
/// `detail.shadow_file` (`none`, `own_import`, `present`), or `None` while nothing tells.
/// Decided per unit the delete covers (the movie; each episode the shadow has a media file
/// for now or ever acted on): the shadow's last file action before `at` (Import/Upgrade: held,
/// its own file; Delete: not held), else its first one after (Delete/Upgrade: held a file it
/// did not import; Import: not held), else a media file it still has now (held, not its own;
/// shadowfs sits over the real library, so the stack's delete can take the shadow's file away
/// afterwards, which is why today's files decide nothing else). With no evidence at all the
/// unit counts as not held once `settled` (past the Delete window), else `None`.
/// `own_import` only when every held unit is the shadow's own import.
fn shadow_file_at(
    i: &ItemKey,
    at: DateTime<Utc>,
    mine: &[Action],
    any_file: bool,
    eps: &[(u32, u32)],
    settled: bool,
) -> Option<&'static str> {
    let units: Vec<ItemKey> = match i.facet {
        Facet::Movie => vec![*i],
        Facet::Series => {
            let mut se: Vec<(u32, u32)> =
                mine.iter()
                    .filter(|a| i.covers(&a.item))
                    .filter_map(|a| a.item.season.zip(a.item.episode))
                    .chain(eps.iter().copied().filter(|&(s, e)| {
                        i.covers(&ItemKey::series(i.tvdb, None, Some(s), Some(e)))
                    }))
                    .collect();
            se.sort_unstable();
            se.dedup();
            se.into_iter()
                .map(|(s, e)| ItemKey::series(i.tvdb, i.tmdb, Some(s), Some(e)))
                .collect()
        }
    };
    if units.is_empty() {
        return settled.then_some("none");
    }
    let mut held_own = Vec::new();
    for u in &units {
        let acts = || mine.iter().filter(|a| a.item.covers(u));
        let before = acts().filter(|a| a.at < at).max_by_key(|a| a.at);
        let after = acts().filter(|a| a.at >= at).min_by_key(|a| a.at);
        let has_now = match (u.season, u.episode) {
            (Some(s), Some(e)) => eps.contains(&(s, e)),
            _ => any_file,
        };
        let (held, own) = match (before.map(|a| a.kind), after.map(|a| a.kind)) {
            (Some(Kind::Delete), _) => (false, false),
            (Some(_), _) => (true, true),
            (None, Some(Kind::Import)) => (false, false),
            (None, Some(_)) => (true, false),
            (None, None) if has_now => (true, false),
            (None, None) if settled => (false, false),
            (None, None) => return None,
        };
        if held {
            held_own.push(own);
        }
    }
    Some(match held_own.as_slice() {
        [] => "none",
        h if h.iter().all(|o| *o) => "own_import",
        _ => "present",
    })
}

/// Every shadow title as `(id, title-level key)`.
async fn shadow_titles(c: &Scryer) -> Result<Vec<(String, ItemKey)>> {
    let mut out = Vec::new();
    for page in 0..MAX_PAGES {
        let d = c
            .query(TITLES, json!({ "limit": 1000, "offset": page * 1000 }))
            .await?;
        let t = &d["titles"];
        for x in t["items"].as_array().into_iter().flatten() {
            if let (Some(id), Some(k)) = (text(x, "id"), title_key(x)) {
                out.push((id.to_string(), k));
            }
        }
        if t["hasMore"].as_bool() != Some(true) {
            return Ok(out);
        }
    }
    Ok(out)
}

/// How long before (a playback hold) or after (a no-match cancel) a stack delete the
/// shadow's maintenance run may lie and still be the race it lost: the matcher's Delete window.
const RACE: Duration = Duration::hours(48);

const RUNS: &str = "query Runs($limit: Int) { maintenanceActionRuns(limit: $limit) {
  titleId subjectKind subjectId status holdReason startedAt finishedAt } }";

/// Marks the stack Deletes the report shows (`SUMMARY_DAYS` back) with what the shadow knew
/// of them:
/// - once, as soon as something tells (`shadow_file_at`, from the shadow's file actions
///   around the delete and, failing those, its current media files): whether the shadow held
///   a file for that item at the delete's time, in `detail.shadow_file`: `none` (it held
///   none of the movie, season or episode), `own_import` (every file it held came from its
///   own Import/Upgrade: files the real Plex never indexed, so the shadow has no watch facts
///   to delete them by), `present`, or `unknown` (the stack row has no id to look up). The matcher tags a one-sided `none` delete `no shadow file`,
///   an `own_import` one `shadow-imported file`.
/// - until found: `detail.raced` when the shadow's maintenance candidate for the item lost
///   the race to the stack, i.e. a run of it was held by `playback_hold` up to `RACE` before
///   the stack's delete, or cancelled `no_match_at_execution` up to `RACE` after it (the real
///   Plex forgets the play once the stack deletes the item). Tagged `raced`.
pub async fn poll_scryer_deletes(c: &Scryer, store: &Store, now: DateTime<Utc>) -> Result<()> {
    let deletes: Vec<Action> = store
        .range(
            now - Duration::days(super::report::SUMMARY_DAYS),
            now + Duration::milliseconds(1),
        )?
        .into_iter()
        .filter(|a| a.side == Side::Stack && a.kind == Kind::Delete)
        .collect();
    let mut cache = Eps::new();
    let undecided: Vec<&Action> = deletes
        .iter()
        .filter(|a| a.detail.get("shadow_file").is_none())
        .collect();
    if !undecided.is_empty() {
        let titles = shadow_titles(c).await?;
        // ponytail: reads every stored action once per new stack delete; keep a per-item last
        // file action if the store grows past ~100k rows.
        let mine: Vec<Action> = store
            .range(DateTime::UNIX_EPOCH, now + Duration::milliseconds(1))?
            .into_iter()
            .filter(|a| {
                a.side == Side::Shadow
                    && matches!(a.kind, Kind::Import | Kind::Upgrade | Kind::Delete)
            })
            .collect();
        // Per title id: whether it has any media file, and the (season, episode) of each.
        let mut files: HashMap<String, (bool, Vec<(u32, u32)>)> = HashMap::new();
        for d in undecided {
            let i = &d.item;
            let id_known = match i.facet {
                Facet::Movie => i.tmdb.is_some(),
                Facet::Series => i.tvdb.is_some(),
            };
            let value = if !id_known {
                Some("unknown")
            } else {
                let (any, eps) = match titles.iter().find(|(_, k)| k.covers(i)) {
                    None => (false, Vec::new()),
                    Some((id, _)) => {
                        if !files.contains_key(id) {
                            let t = c.query(TITLE_FILES, json!({ "id": id })).await?;
                            let media = t["title"]["mediaFiles"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default();
                            let eps: Vec<Value> =
                                media.iter().map(|f| f["episodeId"].clone()).collect();
                            let eps = resolve(c, &mut cache, &Value::Array(eps)).await?;
                            files.insert(id.clone(), (!media.is_empty(), eps));
                        }
                        files[id].clone()
                    }
                };
                shadow_file_at(i, d.at, &mine, any, &eps, now - d.at >= RACE)
            };
            // `None`: nothing tells yet; asked again next poll.
            if let Some(v) = value {
                store.patch(&d.source_ref, |a| a.detail["shadow_file"] = v.into())?;
            }
        }
    }
    let open: Vec<&Action> = deletes
        .iter()
        .filter(|a| a.detail["raced"] != true)
        .collect();
    if open.is_empty() {
        return Ok(());
    }
    // ponytail: the newest 200 runs (the API's cap, no since-filter); every held candidate
    // adds a row per handler pass, so a busy week can push a run out before the poll sees it.
    let d = c.query(RUNS, json!({ "limit": 200 })).await?;
    let mut keys: HashMap<String, Option<ItemKey>> = HashMap::new();
    // (subject, held by playback rather than cancelled, when)
    let mut lost: Vec<(ItemKey, bool, DateTime<Utc>)> = Vec::new();
    for r in d["maintenanceActionRuns"].as_array().into_iter().flatten() {
        let hold = match text(r, "holdReason") {
            Some("playback_hold") => true,
            Some("no_match_at_execution") => false,
            _ => continue,
        };
        let at = text(r, "finishedAt")
            .or(text(r, "startedAt"))
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok());
        let (Some(at), Some(tid)) = (at, text(r, "titleId")) else {
            continue;
        };
        if !keys.contains_key(tid) {
            let t = c.query(TITLE_FILES, json!({ "id": tid })).await?;
            keys.insert(tid.to_string(), title_key(&t["title"]));
        }
        let Some(mut k) = keys[tid] else { continue };
        match text(r, "subjectKind") {
            Some("title") => {}
            Some("episode") => {
                let se = resolve(c, &mut cache, &json!([r["subjectId"]])).await?;
                let Some(&(s, e)) = se.first() else { continue };
                (k.season, k.episode) = (Some(s), Some(e));
            }
            // ponytail: a season subject is a collection id; its number needs another lookup.
            _ => continue,
        }
        lost.push((k, hold, at.with_timezone(&Utc)));
    }
    for d in open {
        let raced = lost.iter().any(|(k, hold, at)| {
            k.covers(&d.item)
                && if *hold {
                    *at <= d.at && d.at - *at <= RACE
                } else {
                    *at >= d.at && *at - d.at <= RACE
                }
        });
        if raced {
            store.patch(&d.source_ref, |a| a.detail["raced"] = true.into())?;
        }
    }
    Ok(())
}

// ---- shadowfs events --------------------------------------------------------------------

#[derive(Deserialize)]
struct FsItem {
    seq: u64,
    event: FsEvent,
}

const FILE_KINDS: [Kind; 5] = [
    Kind::Import,
    Kind::Upgrade,
    Kind::Rename,
    Kind::Delete,
    Kind::Subtitle,
];

/// The file paths an action names: `path`, for a whole-title delete every `paths`, and the
/// download payload an import was linked from (its unlink is the import's payload cleanup).
fn action_paths(a: &Action) -> Vec<&str> {
    let one = a.detail["path"].as_str();
    let many = a.detail["paths"].as_array().into_iter().flatten();
    let linked = a.detail["fs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["op"] == "link");
    one.into_iter()
        .chain(many.filter_map(Value::as_str))
        .chain(linked.filter_map(|f| f["path"].as_str()))
        .map(vp)
        .collect()
}

fn is_subtitle(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "srt" | "ass" | "ssa" | "sub" | "vtt" | "idx")
}

/// `sub` is a subtitle sidecar of the video `video`: same folder, named `<video stem>.*`.
fn sidecar_of(sub: &str, video: &str) -> bool {
    let (Some((sd, sf)), Some((vd, vf))) = (sub.rsplit_once('/'), video.rsplit_once('/')) else {
        return false;
    };
    let stem = vf.rsplit_once('.').map_or(vf, |x| x.0);
    is_subtitle(sub) && sd == vd && sf.strip_prefix(stem).is_some_and(|r| r.starts_with('.'))
}

/// Adds the file operation to the nearest Import/Upgrade/Rename/Delete/Subtitle of the
/// shadow whose path is one of the operation's paths, else to the nearest Delete of the
/// video a deleted subtitle sidecar belongs to. False when there is none (yet).
fn attach(store: &Store, it: &FsItem) -> Result<bool> {
    let ev = &it.event;
    let paths: Vec<&str> = [Some(ev.path.as_str()), ev.path2.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let best = store
        .range(ev.at - Duration::hours(1), ev.at + Duration::hours(1))?
        .into_iter()
        .filter(|a| a.side == Side::Shadow && FILE_KINDS.contains(&a.kind))
        .filter_map(|a| {
            let ap = action_paths(&a);
            let exact = ap.iter().any(|p| paths.contains(p));
            let sidecar =
                a.kind == Kind::Delete && paths.iter().any(|q| ap.iter().any(|p| sidecar_of(q, p)));
            let gap = (a.at - ev.at).num_milliseconds().abs();
            (exact || sidecar).then_some(((!exact, gap), a))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, a)| a);
    let Some(best) = best else { return Ok(false) };
    let op = serde_json::to_value(ev.op)?;
    store.patch(&best.source_ref, |a| {
        let fs = &mut a.detail["fs"];
        if !fs.is_array() {
            *fs = json!([]);
        }
        let list = fs.as_array_mut().unwrap();
        if list.iter().all(|x| x["seq"] != it.seq) {
            list.push(json!({
                "seq": it.seq, "op": op, "path": ev.path, "path2": ev.path2,
                "size": ev.size, "result": ev.result,
            }));
        }
        // A vanished read is evidence only: the lower file went away under the pin.
        if ev.op == FsOp::Refused {
            a.detail["not_exercised"] = true.into();
        }
    })?;
    Ok(true)
}

fn fs_relevant(op: FsOp) -> bool {
    matches!(
        op,
        FsOp::Link
            | FsOp::Rename
            | FsOp::Unlink
            | FsOp::Create
            | FsOp::Write
            | FsOp::Refused
            | FsOp::VanishedRead
    )
}

/// The item a library file belongs to when no action names it: facet from the root,
/// season/episode from the file or its `Season NN` folder, ids from the title map by the
/// title folder ("Show Name (2020)"). `false` when the ids are not known.
fn item_from_path(store: &Store, p: &str) -> Result<(ItemKey, bool)> {
    let comps: Vec<&str> = p.split('/').filter(|c| !c.is_empty()).collect();
    let (season, episode) = se_from_path(p);
    let series = season.is_some()
        || comps.iter().take(2).any(|c| {
            matches!(
                c.to_lowercase().as_str(),
                "tv" | "series" | "shows" | "tv shows"
            )
        });
    let dirs = &comps[..comps.len().saturating_sub(1)];
    // The title folder is the parent of `Season NN`, else the file's own folder.
    let folder = match dirs
        .iter()
        .rposition(|d| d.to_lowercase().starts_with("season "))
    {
        Some(i) if i >= 2 => dirs[i - 1],
        None if dirs.len() >= 3 => dirs[dirs.len() - 1],
        _ => comps.last().copied().unwrap_or(""),
    };
    let bare = folder
        .rsplit_once(" (")
        .filter(|(_, y)| y.strip_suffix(')').is_some_and(is_year))
        .map_or(folder, |(t, _)| t);
    let mut ids = None;
    for t in [folder, bare] {
        ids = ids.or(store.ids_by_title(!series, t)?);
    }
    let (tmdb, tvdb) = ids.unwrap_or((None, None));
    Ok((
        item_for(!series, tmdb, tvdb, (season, episode)),
        ids.is_some(),
    ))
}

/// Reads shadowfs `/events` after `after` and attaches each to the action it belongs to
/// (`detail.fs`; a refused operation also sets `detail.not_exercised`, a vanished read is
/// evidence only). An operation with no action after `GRACE` is dropped, except a refused
/// one: the copy Scryer was refused usually has no import event, so it is stored as its
/// own row (`Subtitle` for a subtitle file, else `Import`) with `detail.not_exercised`,
/// its item derived from the path, and one row per path per day. A vanished read with no
/// action is dropped: it is not something the stack did, so it has no row to pair with.
/// Returns the new cursor, which stays before the first operation still waiting.
pub async fn poll_fs_events(
    c: &Http,
    store: &Store,
    after: u64,
    now: DateTime<Utc>,
) -> Result<u64> {
    let (mut cursor, mut waiting, mut from) = (after, false, after);
    for _ in 0..MAX_PAGES {
        let page: Vec<FsItem> = c
            .get_json(
                "/events",
                &[("after", &from.to_string()), ("limit", &PAGE.to_string())],
            )
            .await?;
        let n = page.len();
        for it in page {
            from = it.seq;
            let done = if !fs_relevant(it.event.op) || attach(store, &it)? {
                true
            } else if now - it.event.at < GRACE {
                false
            } else {
                if it.event.op == FsOp::Refused {
                    let path = &it.event.path;
                    let (item, resolved) = item_from_path(store, path)?;
                    let kind = if is_subtitle(path) {
                        Kind::Subtitle
                    } else {
                        Kind::Import
                    };
                    store.insert_many(&[Action {
                        side: Side::Shadow,
                        kind,
                        item,
                        at: it.event.at,
                        source_ref: format!("fs-refused:{}:{path}", it.event.at.date_naive()),
                        detail: json!({
                            "path": path, "op": it.event.op, "fs_result": it.event.result,
                            "not_exercised": true, "unresolved": !resolved,
                        }),
                        manual: false,
                    }])?;
                }
                true
            };
            waiting |= !done;
            if !waiting {
                cursor = it.seq;
            }
        }
        if n < PAGE {
            break;
        }
    }
    Ok(cursor)
}

// ---- gateway recordings -----------------------------------------------------------------

/// A Plex path to the shadow path it names, through the `(plex root, library root)`
/// pairs of the config (D117: Scryer's path mappings turned the shadow path into Plex's
/// before the call). Longest root first; a path under no root is kept.
fn plex_to_library(path: &str, roots: &[(String, String)]) -> String {
    let best = roots
        .iter()
        .filter(|(p, _)| under(path, p))
        .max_by_key(|(p, _)| p.trim_end_matches('/').len());
    let mapped = match best {
        Some((p, l)) => format!(
            "{}{}",
            l.trim_end_matches('/'),
            &path[p.trim_end_matches('/').len()..]
        ),
        None => path.to_string(),
    };
    vp(mapped.trim_end_matches('/')).to_string()
}

fn item_ref(i: &ItemKey) -> String {
    let n = |v: Option<u64>| v.map_or(String::new(), |v| v.to_string());
    let n32 = |v: Option<u32>| v.map_or(String::new(), |v| v.to_string());
    format!(
        "{:?}:{}:{}:{}:{}",
        i.facet,
        n(i.tvdb),
        n(i.tmdb),
        n32(i.season),
        n32(i.episode)
    )
}

fn q<'a>(query: &'a str, key: &str) -> Option<std::borrow::Cow<'a, str>> {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

/// The shadow's RSS and some interactive grabs carry no download id in their event, so the
/// info hash comes from the gateway's recorded qBittorrent add: the earliest grab without a
/// hash that is at or after the add (and not usenet) gets it, together with the other
/// actions of the same event. True when every hash was placed or nothing could take it
/// within `GRACE`; false while a grab may still arrive (the audit poll is later).
fn fill_hashes(
    store: &Store,
    at: DateTime<Utc>,
    hashes: &[String],
    now: DateTime<Utc>,
) -> Result<bool> {
    for h in hashes {
        let near: Vec<Action> = store
            .range(at - Duration::minutes(1), at + GRACE)?
            .into_iter()
            .filter(|a| {
                a.side == Side::Shadow && a.kind == Kind::Grab && a.detail["not_fetched"] != true
            })
            .collect();
        if near.iter().any(|a| a.detail["hash"].as_str() == Some(h)) {
            continue;
        }
        let first = near
            .iter()
            .filter(|a| {
                a.detail["hash"].is_null()
                    && a.detail["protocol"].as_str() != Some("usenet")
                    && a.at >= at - Duration::seconds(1)
            })
            .min_by_key(|a| a.at);
        let Some(first) = first else {
            if now - at < GRACE {
                return Ok(false);
            }
            continue;
        };
        // `scryer:{seq}:{i}`: every action of the event shares the `scryer:{seq}:` prefix.
        let event = first.source_ref.rsplit_once(':').map_or("", |x| x.0);
        for a in near
            .iter()
            .filter(|a| a.source_ref.rsplit_once(':').map(|x| x.0) == Some(event))
        {
            store.patch(&a.source_ref, |x| x.detail["hash"] = h.clone().into())?;
        }
    }
    Ok(true)
}

/// Gateway recordings after `after`: a Plex section refresh becomes a PlexRefresh of the
/// item(s) whose Import/Rename/Delete/Subtitle path is under the refreshed path
/// (`plex_roots`: `(Plex root, library root)` pairs); a refused account-bound
/// `.torrent` fetch (`would_grab`) becomes a Grab with `detail.not_fetched`, its item
/// resolved from the release name through the store's title map (`detail.unresolved` when
/// the title is unknown). A record whose item is not known yet waits (the cursor stays
/// before it) until `GRACE` has passed, then is stored with `detail.unresolved`. A recorded
/// qBittorrent add fills `detail.hash` of the shadow Grab it belongs to (`fill_hashes`,
/// patched in `store`, so the audit poll must have run first).
pub fn poll_gateway_records(
    rec: &Recorder,
    store: &Store,
    after: u64,
    plex_roots: &[(String, String)],
    now: DateTime<Utc>,
) -> Result<(Vec<Action>, u64)> {
    let (mut out, mut cursor, mut waiting, mut from) = (Vec::new(), after, false, after);
    loop {
        let page = rec.after(from, PAGE)?;
        let n = page.len();
        for (seq, r) in page {
            from = seq;
            let mut done = true;
            match (r.service, r.note.as_str()) {
                (Service::Plex, "plex_refresh") => {
                    let plex_path = q(&r.query, "path").map(|p| p.into_owned());
                    let lib = plex_path.as_deref().map(|p| plex_to_library(p, plex_roots));
                    let mut items: Vec<(ItemKey, DateTime<Utc>)> = Vec::new();
                    if let Some(lib) = &lib {
                        for a in
                            store.range(r.at - Duration::hours(1), r.at + Duration::minutes(10))?
                        {
                            if a.side == Side::Shadow
                                && FILE_KINDS.contains(&a.kind)
                                && action_paths(&a).iter().any(|p| under(p, lib))
                                && !items.iter().any(|(i, _)| *i == a.item)
                            {
                                items.push((a.item, a.at));
                            }
                        }
                    }
                    // What an earlier refresh of this folder already covered is not tied again.
                    let last = match &lib {
                        Some(lib) => store
                            .range(r.at - Duration::hours(1), r.at)?
                            .iter()
                            .chain(out.iter())
                            .filter(|a| {
                                a.kind == Kind::PlexRefresh
                                    && a.at < r.at
                                    && a.detail["unresolved"] == false
                                    && a.detail["path"].as_str() == Some(lib)
                            })
                            .map(|a| a.at)
                            .max(),
                        None => None,
                    };
                    let tied_before = !items.is_empty();
                    items.retain(|(_, at)| last.is_none_or(|l| *at > l));
                    // Everything under the folder was covered by the last refresh of it.
                    let repeat = tied_before && items.is_empty();
                    let items: Vec<ItemKey> = items.into_iter().map(|(i, _)| i).collect();
                    let detail = |unresolved: bool| {
                        json!({ "path": lib, "plex_path": plex_path, "method": r.method,
                                "unresolved": unresolved })
                    };
                    if !items.is_empty() {
                        for item in items {
                            out.push(Action {
                                side: Side::Shadow,
                                kind: Kind::PlexRefresh,
                                item,
                                at: r.at,
                                // By item, not position: a re-read after a late audit poll
                                // must give the same ref to the same item.
                                source_ref: format!("gw:{seq}:{}", item_ref(&item)),
                                detail: detail(false),
                                manual: false,
                            });
                        }
                    } else if repeat {
                    } else if now - r.at < GRACE {
                        done = false;
                    } else {
                        out.push(Action {
                            side: Side::Shadow,
                            kind: Kind::PlexRefresh,
                            item: ItemKey::movie(None),
                            at: r.at,
                            source_ref: format!("gw:{seq}:unresolved"),
                            detail: detail(true),
                            manual: false,
                        });
                    }
                }
                (Service::Prowlarr, "would_grab") => {
                    let file = q(&r.query, "file").map(|f| f.into_owned());
                    let name = file.as_deref().unwrap_or("");
                    let indexer = r
                        .path
                        .trim_matches('/')
                        .split('/')
                        .next()
                        .and_then(|i| i.parse::<u64>().ok());
                    // Scryer may retry a refused fetch on later search cycles: one Grab per
                    // (indexer, release) inside the Grab window.
                    let same = |a: &Action| {
                        a.kind == Kind::Grab
                            && a.detail["not_fetched"] == true
                            && a.at < r.at
                            && a.detail["release"].as_str() == file.as_deref()
                            && a.detail["prowlarr_indexer"] == json!(indexer)
                    };
                    let retry = store
                        .range(r.at - GRAB_WINDOW, r.at)?
                        .iter()
                        .chain(out.iter())
                        .any(same);
                    let rel = parse_release(name);
                    let mut ids = store.ids_by_title(!rel.series, &rel.title)?;
                    // Tracker names: "Название / Original Name / S01 / 2024".
                    for seg in name.split(" / ") {
                        if ids.is_some() {
                            break;
                        }
                        let t = parse_release(seg);
                        if !t.series && !t.title.is_empty() && !all_digits(&t.title) {
                            ids = store.ids_by_title(!rel.series, &t.title)?;
                        }
                    }
                    let (tmdb, tvdb) = ids.unwrap_or((None, None));
                    // A pack is one season-level grab, as the stack writes it.
                    let item = item_for(!rel.series, tmdb, tvdb, (rel.season, rel.episode));
                    if !retry {
                        out.push(Action {
                            side: Side::Shadow,
                            kind: Kind::Grab,
                            item,
                            at: r.at,
                            source_ref: format!("gw:{seq}:0"),
                            detail: json!({
                                "release": file,
                                "not_fetched": true,
                                "prowlarr_indexer": indexer,
                                "unresolved": ids.is_none(),
                            }),
                            manual: false,
                        });
                    }
                }
                (Service::Qbit, "add") => {
                    // Adds are matched in order: while one waits, the later ones wait too.
                    let hashes: Vec<String> = url::form_urlencoded::parse(r.query.as_bytes())
                        .filter(|(k, _)| k == "hash")
                        .map(|(_, v)| v.to_ascii_lowercase())
                        .collect();
                    done = !waiting && fill_hashes(store, r.at, &hashes, now)?;
                }
                _ => {}
            }
            waiting |= !done;
            if !waiting {
                cursor = seq;
            }
        }
        if n < PAGE {
            break;
        }
    }
    // Rows after a waiting record are re-read next time; their source_refs make that
    // idempotent.
    Ok((out, cursor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::record::Recorded;
    use wiremock::matchers::{body_partial_json, body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn fixture(name: &str) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!(
                "{}/tests/fixtures/{name}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        )
        .unwrap()
    }

    fn scryer(server: &MockServer) -> Scryer {
        Scryer::new(&server.uri().parse().unwrap(), "SECRETKEY").unwrap()
    }

    async fn gql(server: &MockServer, needle: &str, data: Value) {
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains(needle))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": data })))
            .mount(server)
            .await;
    }

    /// The collectors may only POST queries to /graphql, with the key in a header.
    async fn only_queries(server: &MockServer) {
        let reqs = server.received_requests().await.unwrap();
        assert!(!reqs.is_empty());
        for r in reqs {
            assert_eq!((r.method.as_str(), r.url.path()), ("POST", "/graphql"));
            assert!(!r.url.as_str().contains("SECRETKEY"));
            assert_eq!(r.headers["authorization"], "Bearer SECRETKEY");
            let b: Value = serde_json::from_slice(&r.body).unwrap();
            assert!(
                b["query"]
                    .as_str()
                    .unwrap()
                    .trim_start()
                    .starts_with("query")
            );
        }
    }

    #[tokio::test]
    async fn audit_events_map_kinds() {
        let server = MockServer::start().await;
        gql(
            &server,
            "auditLog",
            fixture("scryer_audit.json")["data"].clone(),
        )
        .await;
        // Scryer episode ids -> season/episode numbers
        for (id, s, e) in [("e1", "1", "2"), ("e2", "1", "3"), ("e3", "2", "1")] {
            Mock::given(method("POST"))
                .and(body_partial_json(json!({ "variables": { "id": id } })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "data": { "episodeById": { "seasonNumber": s, "episodeNumber": e } }
                })))
                .mount(&server)
                .await;
        }
        let (a, cursor) = poll_scryer_audit(&scryer(&server), 0).await.unwrap();
        assert_eq!(cursor, 20, "the highest sequence seen, mapped or not");
        let got: Vec<(Kind, Option<u32>, Option<u32>)> = a
            .iter()
            .map(|x| (x.kind, x.item.season, x.item.episode))
            .collect();
        assert_eq!(
            got,
            [
                (Kind::Grab, Some(1), Some(2)),     // 10: episode grab
                (Kind::Grab, Some(1), None),        // 11: season pack, one action
                (Kind::Grab, None, None),           // 12: movie
                (Kind::Upgrade, Some(1), Some(2)),  // 13: import with upgrade = true
                (Kind::Import, Some(1), Some(3)),   // 14: plain import
                (Kind::Delete, Some(1), Some(2)), // 16: upgrade cleanup (15, the upgrade event, maps to nothing)
                (Kind::Rename, Some(2), Some(1)), // 17
                (Kind::Subtitle, Some(1), Some(2)), // 19 (18, a recycle purge, maps to nothing)
            ]
        );
        assert!(a.iter().all(|x| x.side == Side::Shadow));
        assert_eq!(
            a[0].item,
            ItemKey::series(Some(4242), Some(99), Some(1), Some(2))
        );
        assert_eq!(
            a[0].detail["hash"],
            "abcdef0123456789abcdef0123456789abcdef01"
        );
        assert_eq!(a[0].detail["cf_score"], 125);
        assert_eq!(a[0].detail["quality"], "WEBDL-1080p");
        assert_eq!(a[2].item, ItemKey::movie(Some(777)));
        assert_eq!(
            a[3].detail["path"],
            "/shadow/media/tv/Show Name (2020)/Season 01/Show Name - S01E02 - Pilot.mkv"
        );
        assert_eq!(
            a[3].detail["hash"],
            "abcdef0123456789abcdef0123456789abcdef01"
        );
        assert_eq!(a[5].detail["reason"], "Upgrade");
        assert!(!a[5].manual);
        assert_eq!(a[7].detail["language"], "en");
        // one action per source row; refs are stable
        let refs: HashSet<_> = a.iter().map(|x| x.source_ref.clone()).collect();
        assert_eq!(refs.len(), a.len());
        only_queries(&server).await;
    }

    #[tokio::test]
    async fn audit_cursor_advances() {
        let server = MockServer::start().await;
        let ev = |seq: i64| {
            json!({ "sequence": seq, "occurredAt": "2026-12-07T10:00:00Z", "actorKind": "SYSTEM",
                "eventType": "RELEASE_GRABBED", "payloadJson": { "type": "release_grabbed", "data": {
                    "title": { "title_name": "M", "facet": "movie", "external_ids": { "tmdb_id": "5" } },
                    "source_title": format!("Movie.2020.{seq}.1080p"), "episode_ids": [] } } })
        };
        // a full page forces a second request from its last sequence
        Mock::given(method("POST"))
            .and(body_partial_json(json!({ "variables": { "after": 0 } })))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "data": { "auditLog": (1..=500).map(ev).collect::<Vec<_>>() } }),
            ))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({ "variables": { "after": 500 } })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "data": { "auditLog": [ev(501)] } })),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({ "variables": { "after": 501 } })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "data": { "auditLog": [] } })),
            )
            .mount(&server)
            .await;
        let c = scryer(&server);
        let (a, cursor) = poll_scryer_audit(&c, 0).await.unwrap();
        assert_eq!((a.len(), cursor), (501, 501));
        let (a, cursor) = poll_scryer_audit(&c, cursor).await.unwrap();
        assert_eq!((a.len(), cursor), (0, 501), "nothing new keeps the cursor");
        only_queries(&server).await;
    }

    #[tokio::test]
    async fn graphql_errors_are_errors_not_empty() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "data": null, "errors": [{ "message": "You do not have permission" }] }),
            ))
            .mount(&server)
            .await;
        let e = poll_scryer_audit(&scryer(&server), 7).await.unwrap_err();
        assert!(e.to_string().contains("permission"), "{e}");
        assert!(!e.to_string().contains("SECRETKEY"));
    }

    #[tokio::test]
    async fn watchlist_request_is_watchlist_add() {
        let server = MockServer::start().await;
        let ev = |seq: i64, rid: &str, facet: &str| {
            json!({ "sequence": seq, "occurredAt": "2026-12-07T10:00:00Z", "actorKind": "USER",
                "eventType": "MEDIA_REQUEST_SUBMITTED", "payloadJson": { "type": "media_request_submitted", "data": {
                    "request_id": rid, "facet": facet, "title_name": "X",
                    "external_ids": [{ "source": "tmdb", "value": "11" }, { "source": "tvdb", "value": "22" }] } } })
        };
        gql(
            &server,
            "auditLog",
            json!({ "auditLog": [ev(1, "r-watch", "series"), ev(2, "r-manual", "movie"), ev(3, "r-movie", "movie")] }),
        )
        .await;
        gql(
            &server,
            "mediaRequests",
            json!({ "mediaRequests": [
                { "id": "r-watch", "origin": { "kind": "PERSONAL_LIST" } },
                { "id": "r-manual", "origin": { "kind": "MANUAL" } },
                { "id": "r-movie", "origin": { "kind": "PERSONAL_LIST" } } ] }),
        )
        .await;
        let (a, _) = poll_scryer_audit(&scryer(&server), 0).await.unwrap();
        assert_eq!(a.len(), 2, "the manual request is not the watchlist");
        assert!(a.iter().all(|x| x.kind == Kind::WatchlistAdd && !x.manual));
        assert_eq!(a[0].item, ItemKey::series(Some(22), Some(11), None, None));
        assert_eq!(a[0].detail["origin"], "watchlist");
        assert_eq!(a[1].item, ItemKey::movie(Some(11)));
        only_queries(&server).await;
    }

    #[tokio::test]
    async fn list_title_added_is_watchlist_add() {
        let server = MockServer::start().await;
        let ev = |seq: i64, facet: &str| {
            json!({ "sequence": seq, "occurredAt": "2026-12-07T16:00:00Z", "actorKind": "USER",
                "eventType": "LIST_TITLE_ADDED", "payloadJson": { "type": "list_title_added", "data": {
                    "list": { "subscription_id": "s1", "list_name": "Watchlist", "provider": "plex" },
                    "title": { "title_name": "Invented Title", "facet": facet,
                               "external_ids": { "tmdb_id": "11", "tvdb_id": "22" } },
                    "library_id": "lib" } } })
        };
        // Answered only when the poll asks for the event type.
        gql(
            &server,
            "LIST_TITLE_ADDED",
            json!({ "auditLog": [ev(1, "movie"), ev(2, "series"), ev(3, "anime")] }),
        )
        .await;
        let (a, cursor) = poll_scryer_audit(&scryer(&server), 0).await.unwrap();
        assert_eq!(cursor, 3);
        assert_eq!(a.len(), 2, "anime is skipped");
        // The list's owner is the actor: still not a manual add.
        assert!(a.iter().all(|x| x.kind == Kind::WatchlistAdd && !x.manual));
        assert_eq!(a[0].item, ItemKey::movie(Some(11)));
        assert_eq!(a[1].item, ItemKey::series(Some(22), Some(11), None, None));
        assert_eq!(a[1].detail["origin"], "list");
        assert_eq!(a[1].detail["provider"], "plex");
        only_queries(&server).await;
    }

    #[tokio::test]
    async fn monitored_poll_flags_watchlist_adds_the_shadow_already_had() {
        let server = MockServer::start().await;
        gql(
            &server,
            "titles",
            json!({ "titles": { "hasMore": false, "items": [
                { "id": "t1", "facet": "MOVIE", "monitored": true, "createdAt": "2026-12-01T00:00:00Z",
                  "externalIds": [{ "source": "tmdb", "value": "1" }], "collections": [] },
                { "id": "t2", "facet": "SERIES", "monitored": true, "createdAt": "2026-12-07T16:00:00Z",
                  "externalIds": [{ "source": "tvdb", "value": "20" }, { "source": "tmdb", "value": "2" }],
                  "collections": [] } ] } }),
        )
        .await;
        let w = |n: &str, item: ItemKey| Action {
            side: Side::Stack,
            kind: Kind::WatchlistAdd,
            item,
            at: "2026-12-07T10:00:00Z".parse().unwrap(),
            source_ref: format!("seerr:{n}"),
            detail: json!({ "origin": "watchlist" }),
            manual: false,
        };
        let store = Store::memory().unwrap();
        store
            .insert_many(&[
                // created before the request: the list will see it in the library
                w("old", ItemKey::movie(Some(1))),
                // created after it: the list added it (Seerr's row has no tvdb)
                w("new", ItemKey::series(None, Some(2), None, None)),
                w("absent", ItemKey::movie(Some(3))),
            ])
            .unwrap();
        let now: DateTime<Utc> = "2026-12-07T20:00:00Z".parse().unwrap();
        poll_scryer_monitored(&scryer(&server), &store, now)
            .await
            .unwrap();
        let flags: Vec<(String, Value)> = store
            .range(now - Duration::days(1), now)
            .unwrap()
            .into_iter()
            .map(|a| (a.source_ref, a.detail["in_shadow"].clone()))
            .collect();
        assert_eq!(
            flags,
            [
                ("seerr:old".to_string(), json!(true)),
                ("seerr:new".to_string(), Value::Null),
                ("seerr:absent".to_string(), Value::Null),
            ]
        );
        only_queries(&server).await;
    }

    /// A Maintainerr delete as the stack collector stores it.
    fn stack_delete(n: &str, item: ItemKey, at: &str) -> Action {
        Action {
            side: Side::Stack,
            kind: Kind::Delete,
            item,
            at: at.parse().unwrap(),
            source_ref: format!("maintainerr:1:{n}"),
            detail: json!({ "source": "maintainerr" }),
            manual: false,
        }
    }

    /// The shadow holds series t1 (tvdb 4242) with a file for S01E01 only, and movie t2
    /// (tmdb 777) with no file.
    async fn mount_shadow_library(server: &MockServer, runs: Value) {
        gql(
            server,
            "maintenanceActionRuns",
            json!({ "maintenanceActionRuns": runs }),
        )
        .await;
        gql(
            server,
            "titles(",
            json!({ "titles": { "hasMore": false, "items": [
                { "id": "t1", "facet": "SERIES", "monitored": true, "createdAt": "2026-12-01T00:00:00Z",
                  "externalIds": [{ "source": "tvdb", "value": "4242" }, { "source": "tmdb", "value": "99" }],
                  "collections": [] },
                { "id": "t2", "facet": "MOVIE", "monitored": true, "createdAt": "2026-12-01T00:00:00Z",
                  "externalIds": [{ "source": "tmdb", "value": "777" }], "collections": [] } ] } }),
        )
        .await;
        for (id, title) in [
            (
                "t1",
                json!({ "facet": "SERIES", "mediaFiles": [{ "episodeId": "e1" }],
                    "externalIds": [{ "source": "tvdb", "value": "4242" }, { "source": "tmdb", "value": "99" }] }),
            ),
            (
                "t2",
                json!({ "facet": "MOVIE", "mediaFiles": [],
                    "externalIds": [{ "source": "tmdb", "value": "777" }] }),
            ),
        ] {
            Mock::given(method("POST"))
                .and(body_string_contains("TitleFiles"))
                .and(body_partial_json(json!({ "variables": { "id": id } })))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "data": { "title": title } })),
                )
                .mount(server)
                .await;
        }
        Mock::given(method("POST"))
            .and(body_string_contains("episodeById"))
            .and(body_partial_json(json!({ "variables": { "id": "e1" } })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": { "episodeById": { "seasonNumber": "1", "episodeNumber": "1" } } })))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn stack_delete_without_a_shadow_file_is_tagged_no_shadow_file() {
        let server = MockServer::start().await;
        mount_shadow_library(&server, json!([])).await;
        let ep = |e| ItemKey::series(Some(4242), None, Some(1), Some(e));
        let store = Store::memory().unwrap();
        store
            .insert_many(&[
                stack_delete("e6", ep(6), "2026-12-07T12:00:00Z"),
                stack_delete("e1", ep(1), "2026-12-07T12:00:00Z"),
                stack_delete("movie", ItemKey::movie(Some(777)), "2026-12-07T12:00:00Z"),
                stack_delete(
                    "absent",
                    ItemKey::series(Some(5), None, Some(1), Some(1)),
                    "2026-12-07T12:00:00Z",
                ),
                stack_delete(
                    "no-id",
                    ItemKey::series(None, None, Some(1), Some(1)),
                    "2026-12-07T12:00:00Z",
                ),
            ])
            .unwrap();
        let now: DateTime<Utc> = "2026-12-07T12:05:00Z".parse().unwrap();
        poll_scryer_deletes(&scryer(&server), &store, now)
            .await
            .unwrap();
        let rows = store.range(now - Duration::days(1), now).unwrap();
        let got: Vec<(&str, &Value)> = rows
            .iter()
            .map(|a| (a.source_ref.as_str(), &a.detail["shadow_file"]))
            .collect();
        // A file the shadow has (and never touched) was held; no file and no file action tell
        // nothing yet: the shadow's own delete or import may still be on its way.
        assert_eq!(
            got,
            [
                ("maintainerr:1:e6", &Value::Null),
                ("maintainerr:1:e1", &json!("present")),
                ("maintainerr:1:movie", &Value::Null),
                ("maintainerr:1:absent", &Value::Null),
                ("maintainerr:1:no-id", &json!("unknown")),
            ]
        );
        // Past the Delete window with still nothing: none.
        let now: DateTime<Utc> = "2026-12-09T12:05:00Z".parse().unwrap();
        poll_scryer_deletes(&scryer(&server), &store, now)
            .await
            .unwrap();
        let rows = store.range(now - Duration::days(3), now).unwrap();
        let got: Vec<&Value> = rows.iter().map(|a| &a.detail["shadow_file"]).collect();
        assert_eq!(
            got,
            [
                &json!("none"),
                &json!("present"),
                &json!("none"),
                &json!("none"),
                &json!("unknown")
            ]
        );
        // Decided once: a later poll does not look again (the file may come or go after the
        // delete).
        let file_reads = || async {
            let reqs = server.received_requests().await.unwrap();
            reqs.iter()
                .filter(|r| {
                    let b = String::from_utf8_lossy(&r.body);
                    b.contains("titles(") || b.contains("TitleFiles")
                })
                .count()
        };
        let asked = file_reads().await;
        poll_scryer_deletes(&scryer(&server), &store, now)
            .await
            .unwrap();
        assert_eq!(file_reads().await, asked);
        // The matcher tags the one-sided `none` rows only.
        let pairs =
            crate::check::matcher::pair(&rows, &crate::check::matcher::Known::default(), now);
        let tagged: Vec<&str> = pairs
            .iter()
            .filter(|p| p.tags.iter().any(|t| t == "no shadow file"))
            .map(|p| p.stack.as_ref().unwrap().source_ref.as_str())
            .collect();
        assert_eq!(
            tagged,
            [
                "maintainerr:1:absent",
                "maintainerr:1:e6",
                "maintainerr:1:movie"
            ]
        );
        // Paired with a shadow delete, the flag tags nothing.
        let mut sh = rows[0].clone();
        sh.side = Side::Shadow;
        sh.source_ref = "scryer:1:0".into();
        let p = crate::check::matcher::pair(
            &[rows[0].clone(), sh],
            &crate::check::matcher::Known::default(),
            now,
        );
        assert!(p[0].tags.is_empty(), "{p:#?}");
        only_queries(&server).await;
    }

    #[tokio::test]
    async fn stack_delete_lost_to_a_playback_hold_or_a_later_no_match_is_raced() {
        let server = MockServer::start().await;
        let run = |ep: &str, reason: Option<&str>, at: &str| {
            json!({ "titleId": "t1", "subjectKind": "episode", "subjectId": ep,
                "status": if reason.is_some() { "held" } else { "succeeded" },
                "holdReason": reason, "startedAt": at, "finishedAt": at })
        };
        mount_shadow_library(
            &server,
            json!([
                // held while someone streamed, 2h18m before the stack deleted
                run("e1", Some("playback_hold"), "2026-12-06T21:42:00Z"),
                // cancelled after the stack's delete made Plex forget the play
                run("e2", Some("no_match_at_execution"), "2026-12-07T09:42:00Z"),
                // cancelled before the stack deleted: a real disagreement
                run("e3", Some("no_match_at_execution"), "2026-12-06T09:42:00Z"),
                // a hold after the delete explains nothing
                run("e4", Some("playback_hold"), "2026-12-07T09:42:00Z"),
                run("e5", None, "2026-12-06T21:42:00Z"),
            ]),
        )
        .await;
        for (id, e) in [("e2", "2"), ("e3", "3"), ("e4", "4"), ("e5", "5")] {
            Mock::given(method("POST"))
                .and(body_string_contains("episodeById"))
                .and(body_partial_json(json!({ "variables": { "id": id } })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "data": { "episodeById": { "seasonNumber": "1", "episodeNumber": e } } })))
                .mount(&server)
                .await;
        }
        let ep = |e| ItemKey::series(Some(4242), None, Some(1), Some(e));
        let store = Store::memory().unwrap();
        let at = "2026-12-07T00:00:00Z";
        store
            .insert_many(
                &(1..=5)
                    .map(|e| stack_delete(&format!("e{e}"), ep(e), at))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let now: DateTime<Utc> = "2026-12-07T10:00:00Z".parse().unwrap();
        poll_scryer_deletes(&scryer(&server), &store, now)
            .await
            .unwrap();
        let rows = store.range(now - Duration::days(1), now).unwrap();
        let raced: Vec<&str> = rows
            .iter()
            .filter(|a| a.detail["raced"] == true)
            .map(|a| a.source_ref.as_str())
            .collect();
        assert_eq!(raced, ["maintainerr:1:e1", "maintainerr:1:e2"]);
        let pairs =
            crate::check::matcher::pair(&rows, &crate::check::matcher::Known::default(), now);
        let tagged: Vec<&str> = pairs
            .iter()
            .filter(|p| p.tags.iter().any(|t| t == "raced"))
            .map(|p| p.stack.as_ref().unwrap().source_ref.as_str())
            .collect();
        assert_eq!(tagged, ["maintainerr:1:e1", "maintainerr:1:e2"]);
        only_queries(&server).await;
    }

    #[tokio::test]
    async fn stack_delete_of_a_shadow_imported_file_is_tagged() {
        let server = MockServer::start().await;
        mount_shadow_library(&server, json!([])).await;
        let e1 = ItemKey::series(Some(4242), Some(99), Some(1), Some(1));
        let store = Store::memory().unwrap();
        // The shadow imported S01E01 itself, days before the stack's delete.
        store
            .insert_many(&[
                shadow_import(
                    e1,
                    "/shadow/media/tv/Show/Season 01/S01E01.mkv",
                    "2026-11-28T10:00:00Z",
                ),
                stack_delete(
                    "own",
                    ItemKey::series(Some(4242), None, Some(1), Some(1)),
                    "2026-12-07T00:00:00Z",
                ),
            ])
            .unwrap();
        let now: DateTime<Utc> = "2026-12-07T00:05:00Z".parse().unwrap();
        poll_scryer_deletes(&scryer(&server), &store, now)
            .await
            .unwrap();
        let rows = store.range(now - Duration::days(1), now).unwrap();
        assert_eq!(rows[0].detail["shadow_file"], "own_import");
        let p = crate::check::matcher::pair(&rows, &crate::check::matcher::Known::default(), now);
        assert!(
            p[0].tags.contains(&"shadow-imported file".to_string()),
            "{p:#?}"
        );
        assert!(!p[0].in_totals());
        // The same file under the pin (no shadow import): an ordinary held file.
        for before in [vec![], vec!["2026-11-28T10:00:00Z", "2026-12-01T10:00:00Z"]] {
            let store = Store::memory().unwrap();
            for (n, at) in before.iter().enumerate() {
                let mut a = shadow_import(e1, "/shadow/media/tv/Show/Season 01/S01E01.mkv", at);
                a.source_ref = format!("s{n}");
                if n == 1 {
                    a.kind = Kind::Delete;
                }
                store.insert_many(&[a]).unwrap();
            }
            store
                .insert_many(&[stack_delete("pin", e1, "2026-12-07T00:00:00Z")])
                .unwrap();
            poll_scryer_deletes(&scryer(&server), &store, now)
                .await
                .unwrap();
            let rows = store.range(now - Duration::days(1), now).unwrap();
            // Deleted again before the stack's delete: the shadow held nothing then, whatever
            // its catalog says now.
            let want = if before.is_empty() { "present" } else { "none" };
            assert_eq!(rows[0].detail["shadow_file"], want, "{before:?}");
        }
        only_queries(&server).await;
    }

    fn file_act(kind: Kind, item: ItemKey, at: &str) -> Action {
        let mut a = shadow_import(item, "/shadow/media/tv/Show/x.mkv", at);
        a.kind = kind;
        a.source_ref = format!("{kind:?}:{at}");
        a
    }

    #[test]
    fn broad_stack_delete_is_own_import_only_when_every_held_file_is() {
        let ep = |s, e| ItemKey::series(Some(5151), Some(51), Some(s), Some(e));
        let series = ItemKey::series(Some(5151), None, None, None);
        let at: DateTime<Utc> = "2026-12-07T00:00:00Z".parse().unwrap();
        // S01-S03 came from the arr import (Plex indexed them, no shadow action); the shadow
        // then imported S03E08 itself. A whole-series delete is a real Missing, not tagged.
        let mine = [file_act(Kind::Import, ep(3, 8), "2026-12-01T00:00:00Z")];
        let pinned = [(1, 1), (2, 1), (3, 1), (3, 8)];
        assert_eq!(
            shadow_file_at(&series, at, &mine, true, &pinned, false),
            Some("present")
        );
        assert_eq!(
            shadow_file_at(&ep(3, 8), at, &mine, true, &pinned, false),
            Some("own_import")
        );
        // Every held file its own import: the whole delete is.
        assert_eq!(
            shadow_file_at(&series, at, &mine, true, &[(3, 8)], false),
            Some("own_import")
        );
    }

    #[test]
    fn a_file_gone_by_poll_time_but_held_at_the_delete_is_not_no_shadow_file() {
        let e1 = ItemKey::series(Some(5151), None, Some(1), Some(1));
        let at: DateTime<Utc> = "2026-12-07T00:00:00Z".parse().unwrap();
        // The stack's delete took the backing file away; the shadow then dropped the file
        // (missing on disk). Its catalog has nothing now.
        let gone = [file_act(Kind::Delete, e1, "2026-12-07T00:03:00Z")];
        assert_eq!(
            shadow_file_at(&e1, at, &gone, false, &[], false),
            Some("present")
        );
        assert_eq!(
            shadow_file_at(&e1, at, &gone, false, &[], true),
            Some("present")
        );
        // Dropped silently, no action: undecided inside the Delete window ...
        assert_eq!(shadow_file_at(&e1, at, &[], false, &[], false), None);
        // ... and an import before the delete still says held (its own file).
        let imported = [file_act(Kind::Import, e1, "2026-12-01T00:00:00Z")];
        assert_eq!(
            shadow_file_at(&e1, at, &imported, false, &[], false),
            Some("own_import")
        );
        // Deleted before the stack's delete, or imported only after it: not held.
        for a in [
            file_act(Kind::Delete, e1, "2026-12-06T21:42:00Z"),
            file_act(Kind::Import, e1, "2026-12-07T06:00:00Z"),
        ] {
            assert_eq!(
                shadow_file_at(&e1, at, &[a], true, &[(1, 1)], false),
                Some("none")
            );
        }
    }

    fn rec_at(service: Service, note: &str, path: &str, query: &str, at: &str) -> Recorded {
        Recorded {
            at: at.parse().unwrap(),
            service,
            method: "GET".into(),
            path: path.into(),
            query: query.into(),
            body_sha1: None,
            note: note.into(),
        }
    }

    fn shadow_import(item: ItemKey, path: &str, at: &str) -> Action {
        Action {
            side: Side::Shadow,
            kind: Kind::Import,
            item,
            at: at.parse().unwrap(),
            source_ref: format!("imp:{path}"),
            detail: json!({ "path": path }),
            manual: false,
        }
    }

    #[test]
    fn would_grab_becomes_grab_not_fetched() {
        let store = Store::memory().unwrap();
        store
            .remember_titles(&[
                (false, "Show Name", Some(99), Some(4242)),
                (true, "Some Movie", Some(777), None),
            ])
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let rec = Recorder::open(&d.path().join("r.db")).unwrap();
        let now: DateTime<Utc> = "2026-12-07T12:00:00Z".parse().unwrap();
        for (idx, file) in [
            (8, "Show.Name.2020.S01E02.1080p.WEB.h264-GRP"),
            (3, "Some.Movie.2019.1080p.BluRay"),
            (3, "Unknown.Thing.S02.720p"),
        ] {
            rec.record(&rec_at(
                Service::Prowlarr,
                "would_grab",
                &format!("/{idx}/download"),
                &format!("link=ENC&file={file}"),
                "2026-12-07T10:00:00Z",
            ))
            .unwrap();
        }
        rec.record(&rec_at(
            Service::Qbit,
            "recorded",
            "/api/v2/torrents/add",
            "",
            "2026-12-07T10:00:00Z",
        ))
        .unwrap();
        let (a, cursor) = poll_gateway_records(&rec, &store, 0, &[], now).unwrap();
        assert_eq!(cursor, 4);
        assert_eq!(a.len(), 3);
        assert!(a.iter().all(|x| x.kind == Kind::Grab
            && x.side == Side::Shadow
            && x.detail["not_fetched"] == true));
        assert_eq!(
            a[0].item,
            ItemKey::series(Some(4242), Some(99), Some(1), Some(2))
        );
        assert_eq!(a[0].detail["prowlarr_indexer"], 8);
        assert_eq!(
            a[0].detail["release"],
            "Show.Name.2020.S01E02.1080p.WEB.h264-GRP"
        );
        assert_eq!(a[1].item, ItemKey::movie(Some(777)));
        assert_eq!(
            a[2].item,
            ItemKey::series(None, None, Some(2), None),
            "a season pack, title unknown"
        );
        assert_eq!(a[2].detail["unresolved"], true);
    }

    #[test]
    fn plex_refresh_is_tied_to_the_item_through_the_path_mapping() {
        let store = Store::memory().unwrap();
        let show = ItemKey::series(Some(4242), Some(99), Some(1), Some(2));
        store
            .insert_many(&[
                shadow_import(
                    show,
                    "/shadow/media/tv/Show Name (2020)/Season 01/S01E02.mkv",
                    "2026-12-07T10:00:00Z",
                ),
                shadow_import(
                    ItemKey::movie(Some(5)),
                    "/shadow/media/movies/Other (2019)/o.mkv",
                    "2026-12-07T10:00:00Z",
                ),
            ])
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let rec = Recorder::open(&d.path().join("r.db")).unwrap();
        // Plex's spelling, `+` is a space (D117): /data/tv/Show+Name+%282020%29
        rec.record(&rec_at(
            Service::Plex,
            "plex_refresh",
            "/library/sections/2/refresh",
            "path=%2Fdata%2Ftv%2FShow+Name+%282020%29&X-Plex-Token=t",
            "2026-12-07T10:00:30Z",
        ))
        .unwrap();
        let roots = vec![
            ("/data/tv".to_string(), "/shadow/media/tv".to_string()),
            (
                "/data/movies".to_string(),
                "/shadow/media/movies".to_string(),
            ),
        ];
        let now: DateTime<Utc> = "2026-12-07T10:01:00Z".parse().unwrap();
        let (a, cursor) = poll_gateway_records(&rec, &store, 0, &roots, now).unwrap();
        assert_eq!((a.len(), cursor), (1, 1));
        assert_eq!((a[0].kind, a[0].item), (Kind::PlexRefresh, show));
        assert_eq!(a[0].detail["path"], "/media/tv/Show Name (2020)");
        assert_eq!(a[0].detail["plex_path"], "/data/tv/Show Name (2020)");

        // an untied refresh waits inside the grace period, then is stored unresolved
        rec.record(&rec_at(
            Service::Plex,
            "plex_refresh",
            "/library/sections/2/refresh",
            "path=%2Fdata%2Ftv%2FNoSuchShow",
            "2026-12-07T10:02:00Z",
        ))
        .unwrap();
        let (a, cursor) = poll_gateway_records(
            &rec,
            &store,
            1,
            &roots,
            "2026-12-07T10:03:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!((a.len(), cursor), (0, 1), "still waiting: the cursor stays");
        let (a, cursor) = poll_gateway_records(
            &rec,
            &store,
            1,
            &roots,
            "2026-12-07T10:20:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!((a.len(), cursor), (1, 2));
        assert_eq!(a[0].detail["unresolved"], true);
    }

    fn fs_ev(op: FsOp, path: &str, path2: Option<&str>, at: &str, result: &str) -> Value {
        json!({ "at": at, "op": op, "path": path, "path2": path2, "size": 10, "result": result })
    }

    #[tokio::test]
    async fn fs_events_attach_by_path_and_a_refused_copy_stands_alone() {
        let store = Store::memory().unwrap();
        let show = ItemKey::series(Some(4242), Some(99), Some(1), Some(2));
        let mut other = shadow_import(
            show,
            "/shadow/media/tv/Show/Season 01/S01E02.mkv",
            "2026-12-07T09:00:00Z",
        );
        other.source_ref = "older".into();
        store
            .insert_many(&[
                other,
                shadow_import(
                    show,
                    "/shadow/media/tv/Show/Season 01/S01E02.mkv",
                    "2026-12-07T10:00:00Z",
                ),
            ])
            .unwrap();
        let server = MockServer::start().await;
        let events = json!([
            { "seq": 1, "event": fs_ev(FsOp::Link, "/torrent/downloads/Show.S01E02/ep.mkv", Some("/media/tv/Show/Season 01/S01E02.mkv"), "2026-12-07T10:00:05Z", "ok") },
            { "seq": 2, "event": fs_ev(FsOp::Mkdir, "/media/tv/Show", None, "2026-12-07T10:00:05Z", "mkdir") },
            { "seq": 3, "event": fs_ev(FsOp::Refused, "/media/movies/Big/big.mkv", None, "2026-12-07T10:00:06Z", "not_exercised") },
            { "seq": 4, "event": fs_ev(FsOp::Create, "/media/tv/Late/x.srt", None, "2026-12-07T10:59:00Z", "create") },
        ]);
        Mock::given(method("GET"))
            .and(path("/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(events))
            .mount(&server)
            .await;
        let c = Http::new(&server.uri().parse().unwrap(), None);
        let now: DateTime<Utc> = "2026-12-07T11:00:00Z".parse().unwrap();
        let cursor = poll_fs_events(&c, &store, 0, now).await.unwrap();
        assert_eq!(
            cursor, 3,
            "the last one is young and has no action yet: it waits"
        );
        let all = store
            .range(
                "2026-12-07T00:00:00Z".parse().unwrap(),
                "2026-12-08T00:00:00Z".parse().unwrap(),
            )
            .unwrap();
        let imp = all
            .iter()
            .find(|a| a.source_ref == "imp:/shadow/media/tv/Show/Season 01/S01E02.mkv")
            .unwrap();
        assert_eq!(imp.detail["fs"][0]["op"], "link");
        assert_eq!(
            imp.detail["fs"][0]["path"],
            "/torrent/downloads/Show.S01E02/ep.mkv"
        );
        assert!(
            all.iter()
                .find(|a| a.source_ref == "older")
                .unwrap()
                .detail
                .get("fs")
                .is_none(),
            "the nearest action only"
        );
        let lone = all
            .iter()
            .find(|a| a.source_ref == "fs-refused:2026-12-07:/media/movies/Big/big.mkv")
            .unwrap();
        assert_eq!(
            (
                lone.kind,
                lone.detail["not_exercised"].clone(),
                lone.detail["unresolved"].clone()
            ),
            (Kind::Import, json!(true), json!(true))
        );
        // running again attaches nothing twice
        poll_fs_events(&c, &store, 0, now).await.unwrap();
        let imp = store
            .range(
                "2026-12-07T09:30:00Z".parse().unwrap(),
                "2026-12-07T10:30:00Z".parse().unwrap(),
            )
            .unwrap();
        let imp = imp
            .iter()
            .find(|a| a.source_ref.starts_with("imp:"))
            .unwrap();
        assert_eq!(imp.detail["fs"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn deleted_subtitle_sidecar_and_payload_cleanup_attach() {
        let store = Store::memory().unwrap();
        let mut del = shadow_import(
            ItemKey::series(Some(4242), Some(99), Some(5), Some(20)),
            "/shadow/media/tv/Show/Season 05/Show - S05E20.mkv",
            "2026-12-07T09:42:00Z",
        );
        (del.kind, del.source_ref) = (Kind::Delete, "del".into());
        store
            .insert_many(&[
                del,
                shadow_import(
                    ItemKey::series(Some(4242), Some(99), Some(2), Some(7)),
                    "/shadow/media/tv/Show/Season 02/Show - S02E07.mkv",
                    "2026-12-07T06:28:00Z",
                ),
            ])
            .unwrap();
        let server = MockServer::start().await;
        let events = json!([
            { "seq": 1, "event": fs_ev(FsOp::Unlink, "/media/tv/Show/Season 05/Show - S05E20.mkv", None, "2026-12-07T09:42:00Z", "ok") },
            { "seq": 2, "event": fs_ev(FsOp::Unlink, "/media/tv/Show/Season 05/Show - S05E20.en.srt", None, "2026-12-07T09:42:01Z", "ok") },
            // another video's subtitle in the same folder is not this delete's
            { "seq": 3, "event": fs_ev(FsOp::Unlink, "/media/tv/Show/Season 05/Show - S05E2.en.srt", None, "2026-12-07T09:42:01Z", "ok") },
            // import by hardlink, then the payload's cleanup a second later
            { "seq": 4, "event": fs_ev(FsOp::Link, "/torrent/downloads/Show.S02E07.1080p.mkv", Some("/media/tv/Show/Season 02/Show - S02E07.mkv"), "2026-12-07T06:28:00Z", "ok") },
            { "seq": 5, "event": fs_ev(FsOp::Unlink, "/torrent/downloads/Show.S02E07.1080p.mkv", None, "2026-12-07T06:28:01Z", "ok") },
        ]);
        Mock::given(method("GET"))
            .and(path("/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(events))
            .mount(&server)
            .await;
        let c = Http::new(&server.uri().parse().unwrap(), None);
        let now: DateTime<Utc> = "2026-12-07T11:00:00Z".parse().unwrap();
        assert_eq!(poll_fs_events(&c, &store, 0, now).await.unwrap(), 5);
        let all = store
            .range(
                "2026-12-07T00:00:00Z".parse().unwrap(),
                "2026-12-08T00:00:00Z".parse().unwrap(),
            )
            .unwrap();
        let fs = |r: &str| -> Vec<(String, String)> {
            let a = all.iter().find(|a| a.source_ref == r).unwrap();
            a.detail["fs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    (
                        f["op"].as_str().unwrap().into(),
                        f["path"].as_str().unwrap().into(),
                    )
                })
                .collect()
        };
        let p = |op: &str, path: &str| (op.to_string(), path.to_string());
        assert_eq!(
            fs("del"),
            [
                p("unlink", "/media/tv/Show/Season 05/Show - S05E20.mkv"),
                p("unlink", "/media/tv/Show/Season 05/Show - S05E20.en.srt"),
            ]
        );
        assert_eq!(
            fs("imp:/shadow/media/tv/Show/Season 02/Show - S02E07.mkv"),
            [
                p("link", "/torrent/downloads/Show.S02E07.1080p.mkv"),
                p("unlink", "/torrent/downloads/Show.S02E07.1080p.mkv"),
            ]
        );
        assert_eq!(all.len(), 2, "the stray subtitle is dropped, not stored");
    }

    #[tokio::test]
    async fn monitored_scopes_do_not_wipe_each_other() {
        let server = MockServer::start().await;
        let titles = |show: bool, s2: bool| {
            json!({ "titles": { "hasMore": false, "items": [
                { "id": "t1", "facet": "SERIES", "monitored": show,
                  "externalIds": [{ "source": "tvdb", "value": "1001" }, { "source": "tmdb", "value": "2001" }],
                  "collections": [{ "collectionType": "SEASON", "collectionIndex": "1", "monitored": true },
                                  { "collectionType": "SEASON", "collectionIndex": "2", "monitored": s2 }] },
                { "id": "t2", "facet": "ANIME", "monitored": true, "externalIds": [], "collections": [] } ] } })
        };
        let store = Store::memory().unwrap();
        let now: DateTime<Utc> = "2026-12-07T20:00:00Z".parse().unwrap();
        let c = scryer(&server);
        for shadow_state in [(true, true), (true, true), (true, false)] {
            server.reset().await;
            gql(&server, "titles", titles(shadow_state.0, shadow_state.1)).await;
            let a = poll_scryer_monitored(&c, &store, now).await.unwrap();
            let expect = usize::from(shadow_state == (true, false));
            assert_eq!(a.len(), expect, "{shadow_state:?}");
            if expect == 1 {
                assert_eq!((a[0].kind, a[0].side), (Kind::Unmonitor, Side::Shadow));
                assert_eq!(
                    a[0].item,
                    ItemKey::series(Some(1001), Some(2001), Some(2), None)
                );
            }
            // the stack's own snapshot, in between, must not disturb the shadow's
            let cat = super::super::stack::Catalog::default();
            super::super::stack::poll_monitored(&store, &cat, now).unwrap();
        }
        only_queries(&server).await;
    }

    fn grab_ev(
        seq: i64,
        at: &str,
        facet: &str,
        name: &str,
        hash: Option<&str>,
        eps: &[&str],
    ) -> Value {
        json!({ "sequence": seq, "occurredAt": at, "actorKind": "SYSTEM",
            "eventType": "RELEASE_GRABBED", "payloadJson": { "type": "release_grabbed", "data": {
                "title": { "title_name": "T", "facet": facet,
                           "external_ids": { "tmdb_id": "5", "tvdb_id": "4242" } },
                "source_title": name, "download_id": hash, "episode_ids": eps,
                "release_facts": { "protocol": "torrent" } } } })
    }

    async fn episodes(server: &MockServer) {
        for (id, s, e) in [("e1", "1", "2"), ("e2", "1", "3"), ("e3", "2", "1")] {
            Mock::given(method("POST"))
                .and(body_partial_json(json!({ "variables": { "id": id } })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "data": { "episodeById": { "seasonNumber": s, "episodeNumber": e } }
                })))
                .mount(server)
                .await;
        }
    }

    #[tokio::test]
    async fn pack_without_a_season_token_is_one_grab_per_season() {
        let server = MockServer::start().await;
        episodes(&server).await;
        gql(
            &server,
            "auditLog",
            json!({ "auditLog": [
                grab_ev(1, "2026-12-07T10:00:00Z", "series", "Show Name Complete Collection 1080p", None, &["e1", "e2", "e3"]),
                grab_ev(2, "2026-12-07T10:01:00Z", "series", "Show.Name.S01E02-E03.1080p", None, &["e1", "e2"]),
                grab_ev(3, "2026-12-07T10:02:00Z", "series", "Show Name Season 1 Complete 1080p", None, &[]),
                grab_ev(4, "2026-12-07T10:03:00Z", "series", "Show Name Special 1080p", None, &["e1"]),
            ] }),
        )
        .await;
        let (a, _) = poll_scryer_audit(&scryer(&server), 0).await.unwrap();
        let got: Vec<(&str, Option<u32>, Option<u32>)> = a
            .iter()
            .map(|x| (&x.source_ref[..], x.item.season, x.item.episode))
            .collect();
        assert_eq!(
            got,
            [
                ("scryer:1:0", Some(1), None),    // S01 has two episodes: a pack
                ("scryer:1:1", Some(2), Some(1)), // S02 has one: an episode
                ("scryer:2:0", Some(1), Some(2)), // an explicit multi-episode name: per episode
                ("scryer:2:1", Some(1), Some(3)),
                ("scryer:3:0", Some(1), None), // "Season 1" in words, no episode ids
                ("scryer:4:0", Some(1), Some(2)), // one episode, no marker: still an episode
            ]
        );
    }

    #[tokio::test]
    async fn rss_grab_gets_its_hash_from_the_qbit_add() {
        let server = MockServer::start().await;
        gql(
            &server,
            "auditLog",
            json!({ "auditLog": [
                grab_ev(1, "2026-12-07T10:00:05Z", "movie", "Movie.One.2020.1080p", None, &[]),
                grab_ev(2, "2026-12-07T10:00:35Z", "movie", "Movie.Two.2021.1080p", None, &[]),
                grab_ev(3, "2026-12-07T10:01:00Z", "movie", "Movie.Three.2022.1080p", Some("CCCC"), &[]),
            ] }),
        )
        .await;
        let (grabs, _) = poll_scryer_audit(&scryer(&server), 0).await.unwrap();
        assert_eq!(
            grabs[0].detail["hash"],
            Value::Null,
            "an RSS grab has no download id"
        );
        let store = Store::memory().unwrap();
        store.insert_many(&grabs[..1]).unwrap();
        let d = tempfile::tempdir().unwrap();
        let rec = Recorder::open(&d.path().join("r.db")).unwrap();
        for (h, at) in [
            ("AAAA", "10:00:04"),
            ("BBBB", "10:00:34"),
            ("CCCC", "10:00:59"),
        ] {
            rec.record(&rec_at(
                Service::Qbit,
                "add",
                "/api/v2/torrents/add",
                &format!("category=scryer-shadow&hash={h}"),
                &format!("2026-12-07T{at}Z"),
            ))
            .unwrap();
        }
        let hash_of = |r: &str| {
            let all = store
                .range(
                    "2026-12-07T00:00:00Z".parse().unwrap(),
                    "2026-12-08T00:00:00Z".parse().unwrap(),
                )
                .unwrap();
            all.into_iter().find(|a| a.source_ref == r).unwrap().detail["hash"].clone()
        };
        let t = |s: &str| -> DateTime<Utc> { s.parse().unwrap() };
        // the second add has no grab yet: it waits, the first is filled in
        let (_, cursor) =
            poll_gateway_records(&rec, &store, 0, &[], t("2026-12-07T10:01:00Z")).unwrap();
        assert_eq!(cursor, 1);
        assert_eq!(hash_of("scryer:1:0"), "aaaa");
        store.insert_many(&grabs[1..]).unwrap();
        let (_, cursor) =
            poll_gateway_records(&rec, &store, cursor, &[], t("2026-12-07T10:02:00Z")).unwrap();
        assert_eq!(cursor, 3);
        assert_eq!(
            hash_of("scryer:2:0"),
            "bbbb",
            "in order, not the nearest unhashed one"
        );
        assert_eq!(
            hash_of("scryer:3:0"),
            "cccc",
            "a grab that had its hash is left alone"
        );
        // an add that never gets a grab stops waiting after GRACE
        rec.record(&rec_at(
            Service::Qbit,
            "add",
            "/api/v2/torrents/add",
            "hash=DDDD",
            "2026-12-07T10:05:00Z",
        ))
        .unwrap();
        let (_, c) =
            poll_gateway_records(&rec, &store, cursor, &[], t("2026-12-07T10:06:00Z")).unwrap();
        assert_eq!(c, 3);
        let (_, c) =
            poll_gateway_records(&rec, &store, cursor, &[], t("2026-12-07T10:30:00Z")).unwrap();
        assert_eq!(c, 4);
    }

    #[test]
    fn plex_refresh_refs_follow_the_item_and_do_not_refan() {
        let store = Store::memory().unwrap();
        let ep = |e| ItemKey::series(Some(4242), Some(99), Some(1), Some(e));
        let dir = "/shadow/media/tv/Show Name (2020)/Season 01";
        let imp = |e: u32, at: &str| {
            let mut a = shadow_import(ep(e), &format!("{dir}/S01E0{e}.mkv"), at);
            a.source_ref = format!("imp:{e}");
            a
        };
        store
            .insert_many(&[imp(1, "2026-12-07T10:00:00Z")])
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let rec = Recorder::open(&d.path().join("r.db")).unwrap();
        let refresh = |at: &str| {
            rec.record(&rec_at(
                Service::Plex,
                "plex_refresh",
                "/library/sections/2/refresh",
                "path=%2Fdata%2Ftv%2FShow+Name+%282020%29",
                at,
            ))
            .unwrap();
        };
        let roots = vec![("/data/tv".to_string(), "/shadow/media/tv".to_string())];
        let now: DateTime<Utc> = "2026-12-07T11:00:00Z".parse().unwrap();
        // a waiting refresh first (cursor stays), then the one for episode 1
        rec.record(&rec_at(
            Service::Plex,
            "plex_refresh",
            "/library/sections/2/refresh",
            "path=%2Fdata%2Ftv%2FNoSuchShow",
            "2026-12-07T10:50:00Z",
        ))
        .unwrap();
        refresh("2026-12-07T10:01:00Z");
        let (a1, cursor) = poll_gateway_records(
            &rec,
            &store,
            0,
            &roots,
            "2026-12-07T10:55:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!((a1.len(), cursor), (1, 0));
        // a late audit poll brings an earlier import in the window: the first row keeps its ref
        store
            .insert_many(&[imp(2, "2026-12-07T09:59:00Z")])
            .unwrap();
        let (a2, _) = poll_gateway_records(&rec, &store, 0, &roots, now).unwrap();
        let refs = |v: &[Action]| {
            v.iter()
                .map(|x| x.source_ref.clone())
                .collect::<HashSet<_>>()
        };
        assert!(
            refs(&a1).is_subset(&refs(&a2)),
            "{:?} vs {:?}",
            refs(&a1),
            refs(&a2)
        );
        assert_eq!(refs(&a2).len(), a2.len(), "no duplicate ref");
        assert_eq!(
            a2.iter()
                .filter(|x| x.detail["unresolved"] == false)
                .count(),
            2
        );
        // the next refresh of the same folder ties only to what is newer than the last
        store.insert_many(&a2).unwrap();
        store
            .insert_many(&[imp(3, "2026-12-07T10:05:00Z")])
            .unwrap();
        refresh("2026-12-07T10:06:00Z");
        let (a3, _) = poll_gateway_records(&rec, &store, 2, &roots, now).unwrap();
        let tied: Vec<_> = a3
            .iter()
            .filter(|x| x.at == "2026-12-07T10:06:00Z".parse::<DateTime<Utc>>().unwrap())
            .collect();
        assert_eq!(tied.len(), 1, "{tied:?}");
        assert_eq!(tied[0].item, ep(3));
    }

    #[tokio::test]
    async fn monitored_includes_specials_as_season_zero() {
        let server = MockServer::start().await;
        let titles = |m: bool| {
            json!({ "titles": { "hasMore": false, "items": [
                { "id": "t1", "facet": "SERIES", "monitored": true,
                  "externalIds": [{ "source": "tvdb", "value": "1001" }],
                  "collections": [{ "collectionType": "SPECIALS", "collectionIndex": "0", "monitored": m }] } ] } })
        };
        let store = Store::memory().unwrap();
        let now: DateTime<Utc> = "2026-12-07T20:00:00Z".parse().unwrap();
        let c = scryer(&server);
        gql(&server, "titles", titles(true)).await;
        assert!(
            poll_scryer_monitored(&c, &store, now)
                .await
                .unwrap()
                .is_empty()
        );
        server.reset().await;
        gql(&server, "titles", titles(false)).await;
        let a = poll_scryer_monitored(&c, &store, now).await.unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].item, ItemKey::series(Some(1001), None, Some(0), None));
    }

    #[tokio::test]
    async fn title_delete_keeps_its_paths_so_fs_events_attach() {
        let server = MockServer::start().await;
        gql(
            &server,
            "auditLog",
            json!({ "auditLog": [{ "sequence": 5, "occurredAt": "2026-12-07T10:00:00Z", "actorKind": "USER",
                "eventType": "TITLE_DELETED", "payloadJson": { "type": "title_deleted", "data": {
                    "title": { "title_name": "T", "facet": "movie", "external_ids": { "tmdb_id": "5" } },
                    "deleted_paths": ["/shadow/media/movies/Big (2019)/big.mkv", "/shadow/media/movies/Big (2019)/big.srt"] } } }] }),
        )
        .await;
        let (a, _) = poll_scryer_audit(&scryer(&server), 0).await.unwrap();
        assert_eq!(a.len(), 1);
        let store = Store::memory().unwrap();
        store.insert_many(&a).unwrap();
        let fs = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "seq": 1, "event": fs_ev(FsOp::Unlink, "/media/movies/Big (2019)/big.srt", None, "2026-12-07T10:00:01Z", "unlink") },
            ])))
            .mount(&fs)
            .await;
        let c = Http::new(&fs.uri().parse().unwrap(), None);
        let cursor = poll_fs_events(&c, &store, 0, "2026-12-07T10:00:02Z".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(cursor, 1, "attached, not waiting");
        let all = store
            .range(
                "2026-12-07T00:00:00Z".parse().unwrap(),
                "2026-12-08T00:00:00Z".parse().unwrap(),
            )
            .unwrap();
        assert_eq!(all[0].detail["fs"][0]["op"], "unlink");
    }

    #[tokio::test]
    async fn standalone_refused_resolves_its_item_and_vanished_reads_are_not_imports() {
        let store = Store::memory().unwrap();
        store
            .remember_titles(&[(false, "Show Name", Some(99), Some(4242))])
            .unwrap();
        let show = "/media/tv/Show Name (2020)/Season 01/Show Name - S01E02.en.srt";
        let mut imp = shadow_import(
            ItemKey::series(Some(4242), Some(99), Some(1), Some(2)),
            "/shadow/media/tv/Show Name (2020)/Season 01/Show Name - S01E02.mkv",
            "2026-12-07T10:00:00Z",
        );
        imp.source_ref = "imp".into();
        store.insert_many(&[imp]).unwrap();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "seq": 1, "event": fs_ev(FsOp::Refused, show, None, "2026-12-07T10:00:06Z", "write EROFS") },
                { "seq": 2, "event": fs_ev(FsOp::Refused, show, None, "2026-12-07T10:00:07Z", "write EROFS") },
                // a vanished read of a library file no action names: not an import
                { "seq": 3, "event": fs_ev(FsOp::VanishedRead, "/media/tv/Old/Season 01/S01E01.mkv", None, "2026-12-07T10:00:08Z", "EIO") },
                // a vanished read of an imported file: evidence only
                { "seq": 4, "event": fs_ev(FsOp::VanishedRead, "/media/tv/Show Name (2020)/Season 01/Show Name - S01E02.mkv", None, "2026-12-07T10:00:09Z", "EIO") },
            ])))
            .mount(&server)
            .await;
        let c = Http::new(&server.uri().parse().unwrap(), None);
        let now: DateTime<Utc> = "2026-12-07T11:00:00Z".parse().unwrap();
        let cursor = poll_fs_events(&c, &store, 0, now).await.unwrap();
        assert_eq!(cursor, 4);
        poll_fs_events(&c, &store, 0, now).await.unwrap();
        let all = store
            .range(
                "2026-12-07T00:00:00Z".parse().unwrap(),
                "2026-12-08T00:00:00Z".parse().unwrap(),
            )
            .unwrap();
        assert_eq!(
            all.len(),
            2,
            "one standalone row for the refused path, none for the vanished read: {all:?}"
        );
        let r = all.iter().find(|a| a.source_ref != "imp").unwrap();
        assert_eq!(r.kind, Kind::Subtitle);
        assert_eq!(
            r.item,
            ItemKey::series(Some(4242), Some(99), Some(1), Some(2))
        );
        assert_eq!(r.detail["not_exercised"], true);
        let i = all.iter().find(|a| a.source_ref == "imp").unwrap();
        assert_eq!(i.detail["fs"][0]["op"], "vanished_read");
        assert!(
            i.detail.get("not_exercised").is_none(),
            "a vanished read does not make an import unexercised"
        );
    }

    #[test]
    fn would_grab_finds_tracker_style_titles_and_dedupes_retries() {
        let store = Store::memory().unwrap();
        store
            .remember_titles(&[(false, "Original Name", Some(99), Some(4242))])
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let rec = Recorder::open(&d.path().join("r.db")).unwrap();
        for at in ["10:00:00", "10:05:00"] {
            rec.record(&rec_at(
                Service::Prowlarr,
                "would_grab",
                "/3/download",
                "link=ENC&file=Название / Original Name / S01 / 2024",
                &format!("2026-12-07T{at}Z"),
            ))
            .unwrap();
        }
        let now: DateTime<Utc> = "2026-12-07T12:00:00Z".parse().unwrap();
        let (a, cursor) = poll_gateway_records(&rec, &store, 0, &[], now).unwrap();
        assert_eq!(cursor, 2);
        assert_eq!(a.len(), 1, "a retry of the same fetch is not a second grab");
        assert_eq!(
            a[0].item,
            ItemKey::series(Some(4242), Some(99), Some(1), None)
        );
        assert_eq!(a[0].detail["unresolved"], false);
        // the same poll again, after the first was stored, still adds nothing new
        store.insert_many(&a).unwrap();
        let (b, _) = poll_gateway_records(&rec, &store, 0, &[], now).unwrap();
        assert!(
            b.iter()
                .all(|x| a.iter().any(|y| y.source_ref == x.source_ref))
        );
    }

    #[test]
    fn names_and_paths() {
        let r = parse_release("Show.Name.2020.S01E02.1080p.WEB-DL");
        assert_eq!(
            (r.title.as_str(), r.series, r.season, r.episode),
            ("Show Name", true, Some(1), Some(2))
        );
        let r = parse_release("Show Name - S03 (1080p)");
        assert_eq!(
            (r.title.as_str(), r.season, r.episode),
            ("Show Name", Some(3), None)
        );
        let r = parse_release("Show Name Season 1 Complete 1080p");
        assert_eq!(
            (r.title.as_str(), r.series, r.season, r.episode),
            ("Show Name", true, Some(1), None)
        );
        let r = parse_release("Some.Movie.2019.1080p.BluRay");
        assert_eq!((r.title.as_str(), r.series), ("Some Movie", false));
        assert_eq!(
            se_from_path("/shadow/media/tv/Show/Season 02/Show - 2x05 - T.mkv"),
            (Some(2), Some(5))
        );
        assert_eq!(
            se_from_path("/shadow/media/tv/Show/Season 02/extras.mkv"),
            (Some(2), None)
        );
        assert_eq!(vp("/shadow/media/tv/x"), "/media/tv/x");
        assert_eq!(vp("/shadowy/x"), "/shadowy/x");
        assert_eq!(sxe("1920x1080"), None);
    }
}
