//! Stack-side collectors: what Sonarr, Radarr, Bazarr, Maintainerr and Seerr did, read
//! with GETs only (`Http` has no other method) and turned into `Action`s. Credentials are
//! never copied into an action: the `downloadUrl` of a grab is reduced to its Prowlarr
//! indexer id and its decoded `link` parameter.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use serde_json::{Value, json};
use url::Url;

use super::Http;
use super::action::{Action, Facet, ItemKey, Kind, Side, Store};
use crate::gateway::prowlarr::StackGrabs;

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|x| !x.is_empty())
}

/// An id as the arrs write it: 0 means unknown.
fn id(v: &Value, key: &str) -> Option<u64> {
    v.get(key)?.as_u64().filter(|n| *n > 0)
}

fn time(v: &Value, key: &str) -> Result<DateTime<Utc>> {
    let t = s(v, key).with_context(|| format!("row without `{key}`"))?;
    Ok(DateTime::parse_from_rfc3339(t)
        .with_context(|| format!("bad time {t:?}"))?
        .with_timezone(&Utc))
}

fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

// ---- the arrs' own lists: ids, titles and monitored flags -------------------------------

pub struct SeriesRec {
    pub id: u64,
    pub tvdb: Option<u64>,
    pub tmdb: Option<u64>,
    pub title: String,
    pub monitored: bool,
    pub seasons: Vec<(u32, bool)>,
}

pub struct MovieRec {
    pub id: u64,
    pub tmdb: Option<u64>,
    pub title: String,
    pub monitored: bool,
}

/// Sonarr's series and Radarr's movies, to translate the internal ids Bazarr uses into
/// tvdb/tmdb keys and to read the monitored flags (Maintainerr's titles go through the
/// store's sticky map instead).
#[derive(Default)]
pub struct Catalog {
    pub series: Vec<SeriesRec>,
    pub movies: Vec<MovieRec>,
}

impl Catalog {
    /// Also adds every title to `store`'s sticky title map (see `poll_maintainerr`).
    pub async fn load(sonarr: &Http, radarr: &Http, store: &Store) -> Result<Self> {
        let series: Vec<Value> = sonarr.get_json("/api/v3/series", &[]).await?;
        let movies: Vec<Value> = radarr.get_json("/api/v3/movie", &[]).await?;
        let cat = Catalog {
            series: series
                .iter()
                .filter_map(|v| {
                    Some(SeriesRec {
                        id: id(v, "id")?,
                        tvdb: id(v, "tvdbId"),
                        tmdb: id(v, "tmdbId"),
                        title: s(v, "title")?.to_string(),
                        monitored: v["monitored"].as_bool().unwrap_or(false),
                        seasons: v["seasons"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|x| {
                                Some((
                                    x["seasonNumber"].as_u64()? as u32,
                                    x["monitored"].as_bool()?,
                                ))
                            })
                            .collect(),
                    })
                })
                .collect(),
            movies: movies
                .iter()
                .filter_map(|v| {
                    Some(MovieRec {
                        id: id(v, "id")?,
                        tmdb: id(v, "tmdbId"),
                        title: s(v, "title")?.to_string(),
                        monitored: v["monitored"].as_bool().unwrap_or(false),
                    })
                })
                .collect(),
        };
        let titles: Vec<_> = cat
            .series
            .iter()
            .map(|x| (false, x.title.as_str(), x.tmdb, x.tvdb))
            .chain(
                cat.movies
                    .iter()
                    .map(|x| (true, x.title.as_str(), x.tmdb, None)),
            )
            .collect();
        store.remember_titles(&titles)?;
        Ok(cat)
    }

    fn series_by_id(&self, id: u64) -> Option<&SeriesRec> {
        self.series.iter().find(|x| x.id == id)
    }

    fn movie_by_id(&self, id: u64) -> Option<&MovieRec> {
        self.movies.iter().find(|x| x.id == id)
    }
}

// ---- Sonarr and Radarr history ----------------------------------------------------------

/// The Prowlarr indexer id (`/{id}/download`) and decoded `link` parameter of a grab's
/// `downloadUrl`. The `apikey` parameter is dropped here and never stored.
fn download_parts(url: &str) -> (Option<u32>, Option<String>) {
    let Ok(u) = Url::parse(url) else {
        return (None, None);
    };
    let segs: Vec<&str> = u.path_segments().map(|s| s.collect()).unwrap_or_default();
    let indexer = segs
        .iter()
        .position(|x| *x == "download")
        .filter(|i| *i > 0)
        .and_then(|i| segs[i - 1].parse().ok());
    let link = u
        .query_pairs()
        .find(|(k, _)| k == "link")
        .map(|(_, v)| v.into_owned());
    (indexer, link)
}

fn score(data: &Value) -> Value {
    match &data["customFormatScore"] {
        Value::String(x) => x.parse::<i64>().map_or(Value::Null, Value::from),
        n => n.clone(),
    }
}

/// `history/since` rows of one arr as actions. Mapping (event types as the arrs write
/// them): grabbed -> Grab; downloadFolderImported -> Import (Upgrade when the same item
/// had a file deleted with reason Upgrade up to `UPGRADE_MARGIN` before it); episodeFileRenamed /
/// movieFileRenamed -> Rename; episodeFileDeleted / movieFileDeleted -> Delete (the reason
/// is kept in detail.reason). Anything else (failed, ignored, folder imports) is dropped;
/// a grab whose download later failed gets `detail.failed` (`failed_hashes`).
/// `manual`: a grab from an interactive or user-invoked search, an import with no download
/// id (manual import), a delete with reason Manual.
/// An Upgrade import follows the delete of the file it replaces within seconds; the
/// collectors read this much further back than asked so the pair is always in one batch
/// (a classification, once stored, is never redone).
const UPGRADE_MARGIN: Duration = Duration::minutes(5);

/// Lowercased download ids of `downloadFailed` rows.
fn failed_hashes(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter(|v| s(v, "eventType").is_some_and(|e| e.eq_ignore_ascii_case("downloadFailed")))
        .filter_map(|v| s(v, "downloadId"))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Only actions at or after `keep_from` are returned; older rows are there to classify.
fn arr_history(
    rows: &[Value],
    movie: bool,
    name: &str,
    keep_from: DateTime<Utc>,
) -> Result<Vec<Action>> {
    struct Row<'a> {
        v: &'a Value,
        kind: Kind,
        item: ItemKey,
        at: DateTime<Utc>,
    }
    let mut parsed = Vec::new();
    for v in rows {
        let kind = match s(v, "eventType").map(str::to_ascii_lowercase).as_deref() {
            Some("grabbed") => Kind::Grab,
            Some("downloadfolderimported") => Kind::Import,
            Some("episodefilerenamed" | "moviefilerenamed") => Kind::Rename,
            Some("episodefiledeleted" | "moviefiledeleted") => Kind::Delete,
            _ => continue,
        };
        let data = &v["data"];
        let item = if movie {
            ItemKey::movie(id(&v["movie"], "tmdbId"))
        } else {
            let pack = kind == Kind::Grab && s(data, "releaseType") == Some("SeasonPack");
            let ep = &v["episode"];
            ItemKey::series(
                id(&v["series"], "tvdbId"),
                id(&v["series"], "tmdbId"),
                ep["seasonNumber"].as_u64().map(|n| n as u32),
                if pack {
                    None
                } else {
                    ep["episodeNumber"].as_u64().map(|n| n as u32)
                },
            )
        };
        parsed.push(Row {
            v,
            kind,
            item,
            at: time(v, "date")?,
        });
    }
    let upgrade_deletes: Vec<(ItemKey, DateTime<Utc>)> = parsed
        .iter()
        .filter(|r| r.kind == Kind::Delete && s(&r.v["data"], "reason") == Some("Upgrade"))
        .map(|r| (r.item, r.at))
        .collect();
    let failed = failed_hashes(rows);
    let mut seen_packs = HashSet::new();
    let mut out = Vec::new();
    for r in parsed {
        if r.at < keep_from {
            continue;
        }
        let (v, data) = (r.v, &r.v["data"]);
        let hash = s(v, "downloadId")
            .or_else(|| s(data, "torrentInfoHash"))
            .map(str::to_ascii_lowercase);
        let rid = v["id"].as_u64().context("history row without id")?;
        let mut source_ref = format!("{name}:{rid}");
        let mut kind = r.kind;
        let mut manual = false;
        let mut detail = json!({
            "release": s(v, "sourceTitle"),
            "quality": v["quality"]["quality"]["name"],
            "hash": hash,
        });
        match kind {
            Kind::Grab => {
                if r.item.facet == Facet::Series && r.item.episode.is_none() {
                    // One action per season pack, not one per episode row.
                    let pack = (hash.clone(), r.item.season);
                    if !seen_packs.insert(pack) {
                        continue;
                    }
                    source_ref = format!(
                        "{name}:pack:{}:{:?}",
                        hash.as_deref().unwrap_or(""),
                        r.item.season
                    );
                }
                let (indexer, link) = s(data, "downloadUrl").map_or((None, None), download_parts);
                // A guid that is a Prowlarr download URL holds the apikey (and an encrypted
                // link that never matches anyway): not kept.
                detail["guid"] = s(data, "guid").filter(|g| !g.contains("apikey=")).into();
                detail["link"] = link.into();
                detail["prowlarr_indexer"] = indexer.into();
                detail["indexer"] = s(data, "indexer").into();
                detail["cf_score"] = score(data);
                detail["size"] = data["size"].clone();
                if hash.as_ref().is_some_and(|h| failed.contains(h)) {
                    detail["failed"] = true.into();
                }
                manual = matches!(
                    s(data, "releaseSource"),
                    Some("InteractiveSearch" | "UserInvokedSearch")
                );
            }
            Kind::Import => {
                if upgrade_deletes
                    .iter()
                    .any(|(i, at)| *i == r.item && *at <= r.at && r.at - *at <= UPGRADE_MARGIN)
                {
                    kind = Kind::Upgrade;
                }
                detail["path"] = s(data, "importedPath").into();
                detail["cf_score"] = score(data);
                manual = hash.is_none();
            }
            Kind::Rename => detail["path"] = s(data, "path").into(),
            _ => {
                detail["reason"] = s(data, "reason").into();
                manual = s(data, "reason") == Some("Manual");
            }
        }
        out.push(Action {
            side: Side::Stack,
            kind,
            item: r.item,
            at: r.at,
            source_ref,
            detail,
            manual,
        });
    }
    Ok(out)
}

/// Also marks the stored grabs whose download failed in this batch (`Store::mark_failed`);
/// the returned grabs are marked already.
pub async fn poll_sonarr(c: &Http, store: &Store, since: DateTime<Utc>) -> Result<Vec<Action>> {
    let rows: Vec<Value> = c
        .get_json(
            "/api/v3/history/since",
            &[
                ("date", &iso(since - UPGRADE_MARGIN)),
                ("includeSeries", "true"),
                ("includeEpisode", "true"),
            ],
        )
        .await?;
    store.mark_failed(&failed_hashes(&rows))?;
    arr_history(&rows, false, "sonarr", since)
}

/// As `poll_sonarr`.
pub async fn poll_radarr(c: &Http, store: &Store, since: DateTime<Utc>) -> Result<Vec<Action>> {
    let rows: Vec<Value> = c
        .get_json(
            "/api/v3/history/since",
            &[
                ("date", &iso(since - UPGRADE_MARGIN)),
                ("includeMovie", "true"),
            ],
        )
        .await?;
    store.mark_failed(&failed_hashes(&rows))?;
    arr_history(&rows, true, "radarr", since)
}

// ---- Bazarr -----------------------------------------------------------------------------

const PAGE: usize = 100;
const MAX_PAGES: usize = 50;

/// Bazarr stamps history with a naive local time (`parsed_timestamp`, `%x %X` of the C
/// locale); `tz_secs` is the east offset of its container's TZ (0 for UTC).
fn bazarr_time(row: &Value, tz_secs: i32) -> Result<DateTime<Utc>> {
    let t = s(row, "parsed_timestamp").context("history row without parsed_timestamp")?;
    let naive = ["%m/%d/%y %H:%M:%S", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(t, f).ok())
        .with_context(|| format!("unrecognised Bazarr timestamp {t:?}"))?;
    let tz = FixedOffset::east_opt(tz_secs).context("bad tz offset")?;
    Ok(tz
        .from_local_datetime(&naive)
        .single()
        .context("ambiguous local time")?
        .with_timezone(&Utc))
}

/// Bazarr's history rows newest first, until one is older than `since`.
async fn bazarr_rows(
    c: &Http,
    path: &str,
    since: DateTime<Utc>,
    tz: i32,
) -> Result<Vec<(Value, DateTime<Utc>)>> {
    let mut out = Vec::new();
    for page in 0..MAX_PAGES {
        let (start, len) = ((page * PAGE).to_string(), PAGE.to_string());
        let body: Value = c
            .get_json(path, &[("start", &start), ("length", &len)])
            .await?;
        let rows = body["data"].as_array().cloned().unwrap_or_default();
        let n = rows.len();
        for r in rows {
            let at = bazarr_time(&r, tz)?;
            if at < since {
                return Ok(out);
            }
            out.push((r, at));
        }
        if n < PAGE {
            break;
        }
    }
    Ok(out)
}

/// Subtitle downloads and upgrades (`description` says "downloaded", "manually
/// downloaded" or "upgraded"); syncs, translations and deletions are not collected.
/// Bazarr identifies items by Sonarr/Radarr internal id, resolved through `cat`.
pub async fn poll_bazarr(
    c: &Http,
    cat: &Catalog,
    since: DateTime<Utc>,
    tz_secs: i32,
) -> Result<Vec<Action>> {
    let mut out = Vec::new();
    for (path, movie) in [
        ("/api/episodes/history", false),
        ("/api/movies/history", true),
    ] {
        for (r, at) in bazarr_rows(c, path, since, tz_secs).await? {
            let desc = s(&r, "description").unwrap_or("").to_ascii_lowercase();
            if !(desc.contains("downloaded") || desc.contains("upgraded")) {
                continue;
            }
            let item = if movie {
                ItemKey::movie(
                    r["radarrId"]
                        .as_u64()
                        .and_then(|i| cat.movie_by_id(i))
                        .and_then(|m| m.tmdb),
                )
            } else {
                let ser = r["sonarrSeriesId"]
                    .as_u64()
                    .and_then(|i| cat.series_by_id(i));
                let (se, ep) = s(&r, "episode_number")
                    .and_then(|x| x.split_once('x'))
                    .map_or((None, None), |(a, b)| (a.parse().ok(), b.parse().ok()));
                ItemKey::series(ser.and_then(|x| x.tvdb), ser.and_then(|x| x.tmdb), se, ep)
            };
            let lang = &r["language"];
            let lang = s(lang, "code2").or_else(|| s(lang, "name")).unwrap_or("");
            let source_ref = format!(
                "bazarr:{}:{}:{}:{lang}:{}",
                if movie { "movie" } else { "ep" },
                if movie {
                    &r["radarrId"]
                } else {
                    &r["sonarrEpisodeId"]
                },
                s(&r, "parsed_timestamp").unwrap_or(""),
                s(&r, "subs_id").unwrap_or("")
            );
            out.push(Action {
                side: Side::Stack,
                kind: Kind::Subtitle,
                item,
                at,
                source_ref,
                detail: json!({
                    "language": lang,
                    "provider": s(&r, "provider"),
                    "score": s(&r, "score"),
                    "path": s(&r, "subtitles_path"),
                    "upgrade": desc.contains("upgraded"),
                }),
                manual: desc.contains("manually"),
            });
        }
    }
    Ok(out)
}

// ---- Maintainerr ------------------------------------------------------------------------

/// `"Show - season 2 - episode 5"` -> (`Show`, 2, 5); `"Show - season 2"`; else the title.
fn parse_subject(sub: &str) -> (&str, Option<u32>, Option<u32>) {
    let (rest, ep) = match sub.rsplit_once(" - episode ") {
        Some((r, e)) if e.parse::<u32>().is_ok() => (r, e.parse().ok()),
        _ => (sub, None),
    };
    match rest.rsplit_once(" - season ") {
        Some((t, se)) if se.parse::<u32>().is_ok() => (t, se.parse().ok(), ep),
        _ => (sub, None, None),
    }
}

/// Maintainerr's deletions. Its collection log (`GET /api/collections`, then
/// `GET /api/collections/logs/{id}/content/{page}`; both paths confirmed against the live
/// instance by the parity capture, see the runbook) says `Successfully handled "<title>"`
/// with a title and no ids. Ids come from the store's sticky title map, not from the arr's
/// current list: a DELETE collection removes the item from the arr, so the title is gone
/// from it by the next poll (a title the map never saw keeps null ids). What "handled"
/// means depends on the collection's `arrAction`: 0, 1, 2 and 5 delete files (Delete);
/// the unmonitor-only and other actions are skipped, `poll_monitored` sees the flip. The
/// rule is the collection title, `arrAction` is kept in detail.
pub async fn poll_maintainerr(
    c: &Http,
    store: &Store,
    since: DateTime<Utc>,
) -> Result<Vec<Action>> {
    let cols: Vec<Value> = c.get_json("/api/collections", &[]).await?;
    let mut out = Vec::new();
    for col in &cols {
        let Some(cid) = col["id"].as_u64() else {
            continue;
        };
        let Some(arr_action) = col["arrAction"]
            .as_u64()
            .filter(|a| matches!(a, 0 | 1 | 2 | 5))
        else {
            continue;
        };
        let movie = col["type"].as_str() == Some("movie");
        'pages: for page in 1..=MAX_PAGES {
            let body: Value = c
                .get_json(
                    &format!("/api/collections/logs/{cid}/content/{page}"),
                    &[("size", "100"), ("sort", "DESC")],
                )
                .await?;
            let items = body["items"].as_array().cloned().unwrap_or_default();
            for it in &items {
                let at = time(it, "timestamp")?;
                if at < since {
                    break 'pages;
                }
                let Some(sub) = s(it, "message")
                    .and_then(|m| m.strip_prefix("Successfully handled \""))
                    .and_then(|m| m.strip_suffix('"'))
                else {
                    continue;
                };
                let (title, se, ep) = parse_subject(sub);
                let (tmdb, tvdb) = store.ids_by_title(movie, title)?.unwrap_or_default();
                let item = if movie {
                    ItemKey::movie(tmdb)
                } else {
                    ItemKey::series(tvdb, tmdb, se, ep)
                };
                out.push(Action {
                    side: Side::Stack,
                    kind: Kind::Delete,
                    item,
                    at,
                    source_ref: format!("maintainerr:{cid}:{}", it["id"]),
                    detail: json!({
                        "source": "maintainerr",
                        "rule": s(col, "title"),
                        "title": title,
                        "arr_action": arr_action,
                    }),
                    manual: false,
                });
            }
            if items.len() < 100 {
                break;
            }
        }
    }
    Ok(out)
}

/// How far apart Maintainerr's log row and the arr's own history row of one deletion are.
const MAINTAINERR_MERGE: Duration = Duration::minutes(2);

/// Maintainerr deletes through the arr's API, so the arr writes its own
/// `episodeFileDeleted`/`movieFileDeleted` row (reason Manual, so `manual`) for the same
/// deletion: one real delete, two Delete actions. Drops each arr Delete that a Maintainerr
/// Delete of the same item (a season-level Maintainerr row covers its episodes, a
/// series-level one its seasons) explains within `MAINTAINERR_MERGE`; the Maintainerr row
/// stays, `manual` false. Idempotent, and order-free: call it after every collection cycle
/// over a range that covers the last few polls; a dropped row's ref is remembered, so
/// re-reading the arr history does not bring it back. Returns how many were dropped.
pub fn merge_maintainerr_deletes(
    store: &Store,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<usize> {
    let deletes: Vec<Action> = store
        .range(from - MAINTAINERR_MERGE, to + MAINTAINERR_MERGE)?
        .into_iter()
        .filter(|a| a.side == Side::Stack && a.kind == Kind::Delete)
        .collect();
    let is_maintainerr = |a: &Action| a.detail["source"] == "maintainerr";
    let covers = |m: &ItemKey, x: &ItemKey| {
        m.facet == x.facet
            && match m.facet {
                Facet::Movie => m.tmdb.is_some() && m.tmdb == x.tmdb,
                Facet::Series => m.tvdb.is_some() && m.tvdb == x.tvdb,
            }
            && m.season.is_none_or(|n| Some(n) == x.season)
            && m.episode.is_none_or(|n| Some(n) == x.episode)
    };
    let absorbed: Vec<String> = deletes
        .iter()
        .filter(|a| !is_maintainerr(a))
        .filter(|a| {
            deletes.iter().any(|m| {
                is_maintainerr(m)
                    && covers(&m.item, &a.item)
                    && (m.at - a.at).abs() <= MAINTAINERR_MERGE
            })
        })
        .map(|a| a.source_ref.clone())
        .collect();
    store.absorb(&absorbed)?;
    Ok(absorbed.len())
}

// ---- monitored flags --------------------------------------------------------------------

/// Unmonitor has no history row: the monitored flags (series and season level for Sonarr,
/// movies for Radarr) are snapshotted in `store` and a true -> false change is an action
/// at `now`. The first call only takes the snapshot.
// ponytail: no episode-level flags (that is one Sonarr call per series every poll); add
// them if Maintainerr or the stack starts unmonitoring single episodes.
pub fn poll_monitored(store: &Store, cat: &Catalog, now: DateTime<Utc>) -> Result<Vec<Action>> {
    let mut keys: HashMap<String, ItemKey> = HashMap::new();
    let mut flags = Vec::new();
    for x in &cat.series {
        let k = ItemKey::series(x.tvdb, x.tmdb, None, None);
        flags.push((format!("s:{}", x.id), x.monitored));
        keys.insert(format!("s:{}", x.id), k);
        for (n, m) in &x.seasons {
            let key = format!("s:{}:{n}", x.id);
            flags.push((key.clone(), *m));
            keys.insert(key, ItemKey::series(x.tvdb, x.tmdb, Some(*n), None));
        }
    }
    for x in &cat.movies {
        flags.push((format!("m:{}", x.id), x.monitored));
        keys.insert(format!("m:{}", x.id), ItemKey::movie(x.tmdb));
    }
    Ok(store
        .swap_monitored("stack", &flags)?
        .into_iter()
        .map(|k| Action {
            side: Side::Stack,
            kind: Kind::Unmonitor,
            item: keys[&k],
            at: now,
            source_ref: format!("monitored:{k}:{}", now.timestamp_millis()),
            detail: json!({}),
            manual: false,
        })
        .collect())
}

// ---- Seerr ------------------------------------------------------------------------------

/// The Seerr user id of the fork owner, the default for `poll_seerr`'s `owner`.
pub const DEFAULT_SEERR_OWNER: u64 = 1;

/// Seerr requests, newest first, until one is older than `since`. Every request is a
/// WatchlistAdd; detail.origin says whose: `watchlist` only for a request Seerr made from
/// the watchlist sync (`isAutoRequest`) of the owner (`requestedBy.id == owner`, since
/// the shadow follows only the owner's Plex watchlist), `other_user_watchlist` for another
/// user's sync, `seerr_manual` for a hand-made request. The matcher tags every origin but
/// `watchlist` `out of scope`. The requesting user's id is kept in detail.
pub async fn poll_seerr(c: &Http, since: DateTime<Utc>, owner: u64) -> Result<Vec<Action>> {
    let mut out = Vec::new();
    for page in 0..MAX_PAGES {
        let skip = (page * PAGE).to_string();
        let body: Value = c
            .get_json(
                "/api/v1/request",
                &[("take", "100"), ("skip", &skip), ("sort", "added")],
            )
            .await?;
        let rows = body["results"].as_array().cloned().unwrap_or_default();
        let n = rows.len();
        for r in rows {
            let at = time(&r, "createdAt")?;
            if at < since {
                return Ok(out);
            }
            let m = &r["media"];
            let requester = r["requestedBy"]["id"].as_u64();
            let item = match s(m, "mediaType") {
                Some("movie") => ItemKey::movie(id(m, "tmdbId")),
                Some("tv") => ItemKey::series(id(m, "tvdbId"), id(m, "tmdbId"), None, None),
                other => bail!("Seerr request {} has media type {other:?}", r["id"]),
            };
            out.push(Action {
                side: Side::Stack,
                kind: Kind::WatchlistAdd,
                item,
                at,
                source_ref: format!("seerr:{}", r["id"]),
                detail: json!({
                    "origin": match (r["isAutoRequest"].as_bool() == Some(true), requester) {
                        (true, Some(u)) if u == owner => "watchlist",
                        (true, _) => "other_user_watchlist",
                        (false, _) => "seerr_manual",
                    },
                    "request": r["id"],
                    "requested_by": requester,
                }),
                manual: false,
            });
        }
        if n < PAGE {
            break;
        }
    }
    Ok(out)
}

// ---- the Prowlarr proxy's question ------------------------------------------------------

/// A stack Grab matches when its Prowlarr indexer id is `indexer_id` and `link` equals,
/// byte for byte, its guid (the Torznab `<guid>`, which the gateway asks with first) or
/// its decoded `link` parameter. Never the whole `downloadUrl`: Prowlarr re-encrypts
/// `link` with a fresh IV on every search, so the stack's URL never equals Scryer's, and a
/// URL match would turn every account-bound grab into `would_grab`. A guid that is itself
/// a Prowlarr download URL carries that encrypted link and will not match; that release
/// stays `would_grab`, which is safe.
impl StackGrabs for Store {
    fn stack_hash_for_download(&self, indexer_id: u32, link: &str) -> Option<String> {
        if link.is_empty() {
            return None;
        }
        self.query_hash(indexer_id, link).ok().flatten()
    }
}

impl Store {
    /// Sets `detail.failed` on the stored stack Grabs with one of these hashes.
    fn mark_failed(&self, hashes: &[String]) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        for h in hashes {
            conn.execute(
                "UPDATE actions SET json = json_set(json, '$.detail.failed', json('true'))
                 WHERE json_extract(json, '$.side') = 'Stack' AND json_extract(json, '$.kind') = 'Grab'
                   AND lower(json_extract(json, '$.detail.hash')) = ?1",
                [h],
            )?;
        }
        Ok(())
    }

    fn query_hash(&self, indexer_id: u32, link: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT json_extract(json, '$.detail.hash') FROM actions
             WHERE json_extract(json, '$.side') = 'Stack' AND json_extract(json, '$.kind') = 'Grab'
               AND json_extract(json, '$.detail.prowlarr_indexer') = ?1
               AND (json_extract(json, '$.detail.guid') = ?2 OR json_extract(json, '$.detail.link') = ?2)
               AND json_extract(json, '$.detail.hash') IS NOT NULL
             ORDER BY at_ms DESC, id DESC LIMIT 1",
            rusqlite::params![indexer_id, link],
            |r| r.get::<_, String>(0),
        ))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    async fn serve(server: &MockServer, p: &str, fixture_name: &str) {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(fixture(fixture_name), "application/json"),
            )
            .mount(server)
            .await;
    }

    fn http(server: &MockServer) -> Http {
        Http::new(
            &server.uri().parse().unwrap(),
            Some(("X-Api-Key", "SECRETKEY".into())),
        )
    }

    /// Every collector may only read: all requests were GETs and none carried the key in
    /// its URL.
    async fn only_gets(server: &MockServer) {
        let reqs = server.received_requests().await.unwrap();
        assert!(!reqs.is_empty());
        for r in reqs {
            assert_eq!(r.method.as_str(), "GET", "{}", r.url);
            assert!(!r.url.as_str().contains("SECRETKEY"), "{}", r.url);
        }
    }

    fn since() -> DateTime<Utc> {
        "2026-12-07T00:00:00Z".parse().unwrap()
    }

    fn kinds(a: &[Action]) -> Vec<Kind> {
        a.iter().map(|x| x.kind).collect()
    }

    #[tokio::test]
    async fn sonarr_history_maps_kinds() {
        let sv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/history/since"))
            .and(query_param("date", "2026-12-06T23:55:00Z"))
            .and(query_param("includeSeries", "true"))
            .and(query_param("includeEpisode", "true"))
            .and(header("X-Api-Key", "SECRETKEY"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(fixture("sonarr_history.json"), "application/json"),
            )
            .mount(&sv)
            .await;
        let a = poll_sonarr(&http(&sv), &Store::memory().unwrap(), since())
            .await
            .unwrap();
        only_gets(&sv).await;
        use Kind::*;
        // failed and folder-imported rows are dropped; the two pack rows are one Grab
        assert_eq!(
            kinds(&a),
            [Grab, Import, Grab, Delete, Upgrade, Rename, Delete, Grab]
        );
        let g = &a[0];
        assert_eq!(
            g.item,
            ItemKey::series(Some(1001), Some(2001), Some(2), Some(3))
        );
        assert_eq!(g.detail["hash"], "abcdef0123456789abcdef0123456789abcdef01");
        assert_eq!(g.detail["guid"], "https://tracker.example/details.php?id=1");
        assert_eq!(g.detail["link"], "ENC+LINK==");
        assert_eq!(g.detail["prowlarr_indexer"], 7);
        assert_eq!(g.detail["indexer"], "TrackerA (Prowlarr)");
        assert_eq!(g.detail["cf_score"], 15);
        assert_eq!(g.source_ref, "sonarr:1");
        assert!(!g.manual && a[2].manual, "interactive search is manual");
        assert_eq!(a[1].detail["path"], "/tv/Show/Season 02/Show - S02E03.mkv");
        assert!(!a[1].manual);
        assert_eq!(a[3].detail["reason"], "Upgrade");
        assert_eq!(
            a[4].item, a[2].item,
            "the import that follows an Upgrade delete is an Upgrade"
        );
        assert_eq!(
            a[5].detail["path"],
            "/tv/Show/Season 02/Show - S02E03 - Title.mkv"
        );
        assert!(a[6].manual, "a delete with reason Manual");
        assert_eq!(
            a[7].item,
            ItemKey::series(Some(1001), Some(2001), Some(3), None)
        );
        assert!(!serde_json::to_string(&a).unwrap().contains("SECRETKEY"));
    }

    #[tokio::test]
    async fn radarr_history_maps_kinds() {
        let rv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/history/since"))
            .and(query_param("includeMovie", "true"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(fixture("radarr_history.json"), "application/json"),
            )
            .mount(&rv)
            .await;
        let a = poll_radarr(&http(&rv), &Store::memory().unwrap(), since())
            .await
            .unwrap();
        only_gets(&rv).await;
        use Kind::*;
        assert_eq!(kinds(&a), [Grab, Import, Delete, Upgrade, Rename, Delete]);
        assert_eq!(a[0].item, ItemKey::movie(Some(3001)));
        assert_eq!(a[0].detail["prowlarr_indexer"], 3);
        assert_eq!(a[0].detail["cf_score"], -5);
        assert!(a[0].manual && a[5].manual && !a[1].manual);
        assert_eq!(a[3].item, ItemKey::movie(Some(3002)));
        assert_eq!(
            a[4].detail["path"],
            "/movies/Movie (2020)/Movie (2020) - Bluray.mkv"
        );
        assert_eq!(a[0].source_ref, "radarr:1");
        assert!(!serde_json::to_string(&a).unwrap().contains("SECRETKEY"));
    }

    async fn catalog(store: &Store) -> Catalog {
        let (sv, rv) = (MockServer::start().await, MockServer::start().await);
        serve(&sv, "/api/v3/series", "sonarr_series.json").await;
        serve(&rv, "/api/v3/movie", "radarr_movies.json").await;
        let c = Catalog::load(&http(&sv), &http(&rv), store).await.unwrap();
        only_gets(&sv).await;
        only_gets(&rv).await;
        c
    }

    #[tokio::test]
    async fn bazarr_history_maps_subtitles() {
        let cat = catalog(&Store::memory().unwrap()).await;
        let bz = MockServer::start().await;
        serve(&bz, "/api/episodes/history", "bazarr_episodes.json").await;
        serve(&bz, "/api/movies/history", "bazarr_movies.json").await;
        let a = poll_bazarr(&http(&bz), &cat, since(), 0).await.unwrap();
        only_gets(&bz).await;
        // the sync row and the row older than `since` are not collected
        assert_eq!(a.len(), 3);
        assert!(a.iter().all(|x| x.kind == Kind::Subtitle));
        assert_eq!(
            a[0].item,
            ItemKey::series(Some(1001), Some(2001), Some(2), Some(3))
        );
        assert_eq!(
            a[0].at,
            "2026-12-07T13:05:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(a[0].detail["language"], "en");
        assert_eq!(a[0].detail["upgrade"], false);
        assert_eq!(a[1].detail["upgrade"], true);
        assert_eq!(a[2].item, ItemKey::movie(Some(3001)));
        assert!(a[2].manual && !a[0].manual);
        // a container in UTC+1 wrote the same wall clock one hour earlier in UTC
        let b = poll_bazarr(&http(&bz), &cat, since(), 3600).await.unwrap();
        assert_eq!(
            b[0].at,
            "2026-12-07T12:05:00Z".parse::<DateTime<Utc>>().unwrap()
        );
    }

    #[tokio::test]
    async fn maintainerr_handled_log_becomes_delete() {
        let store = Store::memory().unwrap();
        catalog(&store).await;
        let mt = MockServer::start().await;
        serve(&mt, "/api/collections", "maintainerr_collections.json").await;
        serve(
            &mt,
            "/api/collections/logs/1/content/1",
            "maintainerr_logs_1.json",
        )
        .await;
        serve(
            &mt,
            "/api/collections/logs/2/content/1",
            "maintainerr_logs_2.json",
        )
        .await;
        let a = poll_maintainerr(&http(&mt), &store, since()).await.unwrap();
        only_gets(&mt).await;
        // "Added ..." rows and rows older than `since` are not deletions
        assert_eq!(a.len(), 2);
        assert!(a.iter().all(|x| x.kind == Kind::Delete));
        assert_eq!(
            a[0].item,
            ItemKey::series(Some(1001), Some(2001), Some(2), None)
        );
        assert_eq!(a[0].detail["rule"], "Delete old shows");
        assert_eq!(a[0].source_ref, "maintainerr:1:31");
        assert_eq!(a[0].detail["arr_action"], 0);
        assert_eq!(a[1].item, ItemKey::movie(Some(3001)));
        // the unmonitor-only collection (arrAction 3) was not even read: no mock for it
        assert!(
            mt.received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| !r.url.path().contains("/logs/3/"))
        );
    }

    #[tokio::test]
    async fn maintainerr_resolves_a_title_the_arr_no_longer_lists() {
        let store = Store::memory().unwrap();
        catalog(&store).await;
        // Maintainerr's DELETE removed the movie from Radarr: the next catalog lacks it
        let (sv, rv) = (MockServer::start().await, MockServer::start().await);
        serve(&sv, "/api/v3/series", "sonarr_series.json").await;
        Mock::given(method("GET"))
            .and(path("/api/v3/movie"))
            .respond_with(ResponseTemplate::new(200).set_body_raw("[]", "application/json"))
            .mount(&rv)
            .await;
        let now = Catalog::load(&http(&sv), &http(&rv), &store).await.unwrap();
        assert!(now.movies.is_empty());
        let mt = MockServer::start().await;
        serve(&mt, "/api/collections", "maintainerr_collections.json").await;
        serve(
            &mt,
            "/api/collections/logs/1/content/1",
            "maintainerr_logs_1.json",
        )
        .await;
        serve(
            &mt,
            "/api/collections/logs/2/content/1",
            "maintainerr_logs_2.json",
        )
        .await;
        let a = poll_maintainerr(&http(&mt), &store, since()).await.unwrap();
        assert_eq!(a[1].item, ItemKey::movie(Some(3001)));
        assert_eq!(a[0].item.tvdb, Some(1001));
    }

    fn arr_delete(r: &str, item: ItemKey, at: &str) -> Action {
        Action {
            side: Side::Stack,
            kind: Kind::Delete,
            item,
            at: at.parse().unwrap(),
            source_ref: r.into(),
            detail: json!({ "reason": "Manual" }),
            manual: true,
        }
    }

    fn maintainerr_delete(r: &str, item: ItemKey, at: &str) -> Action {
        Action {
            manual: false,
            detail: json!({ "source": "maintainerr", "rule": "R" }),
            ..arr_delete(r, item, at)
        }
    }

    #[test]
    fn maintainerr_delete_absorbs_the_arrs_own_delete_row() {
        let store = Store::memory().unwrap();
        let ep = ItemKey::series(Some(1001), Some(2001), Some(2), Some(5));
        let other = ItemKey::series(Some(1001), Some(2001), Some(2), Some(6));
        let movie = ItemKey::movie(Some(3001));
        let arr = [
            arr_delete("sonarr:1", ep, "2026-12-07T05:00:00Z"),
            arr_delete("sonarr:2", other, "2026-12-07T05:00:10Z"), // a hand delete of another episode
            arr_delete("radarr:1", movie, "2026-12-07T06:00:05Z"),
            arr_delete("sonarr:3", ep, "2026-12-07T09:00:00Z"), // same item, hours later: a real manual delete
        ];
        let maint = [
            maintainerr_delete("maintainerr:1:1", ep, "2026-12-07T05:00:30Z"),
            maintainerr_delete("maintainerr:2:1", movie, "2026-12-07T06:00:20Z"),
        ];
        store.insert_many(&maint).unwrap();
        store.insert_many(&arr).unwrap();
        let (from, to) = (since(), since() + Duration::days(1));
        assert_eq!(merge_maintainerr_deletes(&store, from, to).unwrap(), 2);
        assert_eq!(merge_maintainerr_deletes(&store, from, to).unwrap(), 0);
        let left: Vec<_> = store
            .range(from, to)
            .unwrap()
            .into_iter()
            .map(|a| (a.source_ref, a.manual))
            .collect();
        assert_eq!(
            left,
            [
                ("sonarr:2".to_string(), true),
                ("maintainerr:1:1".to_string(), false),
                ("maintainerr:2:1".to_string(), false),
                ("sonarr:3".to_string(), true),
            ]
        );
        // reading the arr history again does not bring the absorbed rows back
        assert_eq!(store.insert_many(&arr).unwrap(), 0);
    }

    #[test]
    fn a_season_level_maintainerr_delete_covers_its_episodes_only() {
        let store = Store::memory().unwrap();
        let season = ItemKey::series(Some(1001), Some(2001), Some(2), None);
        let ep = |s, e| ItemKey::series(Some(1001), Some(2001), Some(s), Some(e));
        store
            .insert_many(&[
                maintainerr_delete("maintainerr:1:1", season, "2026-12-07T05:00:30Z"),
                arr_delete("sonarr:1", ep(2, 1), "2026-12-07T05:00:00Z"),
                arr_delete("sonarr:2", ep(2, 2), "2026-12-07T05:00:01Z"),
                arr_delete("sonarr:3", ep(3, 1), "2026-12-07T05:00:02Z"),
            ])
            .unwrap();
        let to = since() + Duration::days(1);
        assert_eq!(merge_maintainerr_deletes(&store, since(), to).unwrap(), 2);
        // a Maintainerr row whose title was never resolved (no ids) absorbs nothing
        store
            .insert_many(&[maintainerr_delete(
                "maintainerr:1:2",
                ItemKey::movie(None),
                "2026-12-07T05:00:30Z",
            )])
            .unwrap();
        assert_eq!(merge_maintainerr_deletes(&store, since(), to).unwrap(), 0);
    }

    #[test]
    fn subject_parsing() {
        assert_eq!(
            parse_subject("Show - season 2 - episode 5"),
            ("Show", Some(2), Some(5))
        );
        assert_eq!(parse_subject("Show - season 2"), ("Show", Some(2), None));
        assert_eq!(
            parse_subject("Movie - Director's Cut"),
            ("Movie - Director's Cut", None, None)
        );
    }

    fn hand_catalog(show: bool, season2: bool, movie: bool) -> Catalog {
        Catalog {
            series: vec![SeriesRec {
                id: 10,
                tvdb: Some(1001),
                tmdb: Some(2001),
                title: "Show".into(),
                monitored: show,
                seasons: vec![(1, true), (2, season2)],
            }],
            movies: vec![MovieRec {
                id: 20,
                tmdb: Some(3001),
                title: "Movie".into(),
                monitored: movie,
            }],
        }
    }

    #[test]
    fn monitored_flip_emits_unmonitor() {
        let store = Store::memory().unwrap();
        let now: DateTime<Utc> = "2026-12-07T20:00:00Z".parse().unwrap();
        assert!(
            poll_monitored(&store, &hand_catalog(true, true, true), now)
                .unwrap()
                .is_empty(),
            "first call only snapshots"
        );
        let a = poll_monitored(&store, &hand_catalog(true, false, false), now).unwrap();
        assert_eq!(a.len(), 2);
        assert!(a.iter().all(|x| x.kind == Kind::Unmonitor && x.at == now));
        assert!(
            a.iter()
                .any(|x| x.item == ItemKey::series(Some(1001), Some(2001), Some(2), None))
        );
        assert!(a.iter().any(|x| x.item == ItemKey::movie(Some(3001))));
        // still unmonitored: no new action; monitoring it again is not an Unmonitor either
        assert!(
            poll_monitored(&store, &hand_catalog(true, false, false), now)
                .unwrap()
                .is_empty()
        );
        assert!(
            poll_monitored(&store, &hand_catalog(true, true, true), now)
                .unwrap()
                .is_empty()
        );
    }

    fn action(source_ref: &str) -> Action {
        Action {
            side: Side::Stack,
            kind: Kind::Grab,
            item: ItemKey::movie(Some(1)),
            at: since(),
            source_ref: source_ref.into(),
            detail: json!({}),
            manual: false,
        }
    }

    #[test]
    fn insert_is_idempotent_by_source_ref() {
        let store = Store::memory().unwrap();
        assert_eq!(store.insert_many(&[action("a"), action("b")]).unwrap(), 2);
        assert_eq!(store.insert_many(&[action("a"), action("c")]).unwrap(), 1);
        let to = since() + chrono::Duration::hours(1);
        assert_eq!(store.range(since(), to).unwrap().len(), 3);
        assert!(
            store
                .range(to, to + chrono::Duration::hours(1))
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.cursor("sonarr").unwrap(), None);
        store.set_cursor("sonarr", "x").unwrap();
        store.set_cursor("sonarr", "y").unwrap();
        assert_eq!(store.cursor("sonarr").unwrap().as_deref(), Some("y"));
    }

    #[test]
    fn stack_grabs_match_by_guid() {
        let store = Store::memory().unwrap();
        let rows: Vec<Value> = serde_json::from_str(&fixture("sonarr_history.json")).unwrap();
        store
            .insert_many(&arr_history(&rows, false, "sonarr", DateTime::<Utc>::MIN_UTC).unwrap())
            .unwrap();
        let hash = Some("abcdef0123456789abcdef0123456789abcdef01".to_string());
        // Scryer asks with a download URL of its own; the guid is what is the same
        assert_eq!(
            store.stack_hash_for_download(7, "https://tracker.example/details.php?id=1"),
            hash
        );
        // and the decoded link parameter also matches, byte for byte
        assert_eq!(store.stack_hash_for_download(7, "ENC+LINK=="), hash);
        // the same guid on another indexer is another release
        assert_eq!(
            store.stack_hash_for_download(8, "https://tracker.example/details.php?id=1"),
            None
        );
        assert_eq!(store.stack_hash_for_download(7, "ENC+LINK=="), hash);
        // a whole download URL never matches, nor does a prefix or an empty link
        assert_eq!(
            store.stack_hash_for_download(
                7,
                "http://prowlarr:9696/7/download?link=ENC%2BLINK%3D%3D"
            ),
            None
        );
        assert_eq!(store.stack_hash_for_download(7, "ENC+LINK"), None);
        assert_eq!(store.stack_hash_for_download(7, ""), None);
        // a guid that is a Prowlarr download URL holds the apikey and is not kept
        let mut row = rows[0].clone();
        row["data"]["guid"] = "http://prowlarr:9696/7/download?apikey=SECRETKEY&link=E".into();
        let a = arr_history(&[row], false, "sonarr", DateTime::<Utc>::MIN_UTC).unwrap();
        assert!(a[0].detail["guid"].is_null());
    }

    fn history_row(id: u64, event: &str, at: &str, reason: Option<&str>) -> Value {
        json!({
            "id": id, "eventType": event, "date": at, "downloadId": "AA",
            "data": { "reason": reason, "importedPath": "/m/x.mkv" },
            "movie": { "tmdbId": 3001 },
        })
    }

    #[test]
    fn only_the_import_right_after_an_upgrade_delete_is_an_upgrade() {
        // two imports of one movie hours apart, an Upgrade delete only before the second
        let rows = [
            history_row(1, "downloadFolderImported", "2026-12-07T01:00:00Z", None),
            history_row(
                2,
                "movieFileDeleted",
                "2026-12-07T11:00:00Z",
                Some("Upgrade"),
            ),
            history_row(3, "downloadFolderImported", "2026-12-07T11:00:03Z", None),
        ];
        let a = arr_history(&rows, true, "radarr", DateTime::<Utc>::MIN_UTC).unwrap();
        assert_eq!(kinds(&a), [Kind::Import, Kind::Delete, Kind::Upgrade]);
        // an import before its delete, or a delete of another reason, is not one
        let rows = [
            history_row(1, "downloadFolderImported", "2026-12-07T11:00:00Z", None),
            history_row(
                2,
                "movieFileDeleted",
                "2026-12-07T11:00:03Z",
                Some("Upgrade"),
            ),
            history_row(
                3,
                "movieFileDeleted",
                "2026-12-07T12:00:00Z",
                Some("Manual"),
            ),
            history_row(4, "downloadFolderImported", "2026-12-07T12:00:03Z", None),
        ];
        let a = arr_history(&rows, true, "radarr", DateTime::<Utc>::MIN_UTC).unwrap();
        assert_eq!(
            kinds(&a),
            [Kind::Import, Kind::Delete, Kind::Delete, Kind::Import]
        );
    }

    #[tokio::test]
    async fn failed_download_marks_its_grab() {
        // grab and failure in one batch
        let rows = [
            history_row(1, "grabbed", "2026-12-07T10:00:00Z", None),
            history_row(2, "downloadFailed", "2026-12-07T10:30:00Z", None),
        ];
        let a = arr_history(&rows, true, "radarr", DateTime::<Utc>::MIN_UTC).unwrap();
        assert_eq!(kinds(&a), [Kind::Grab]);
        assert_eq!(a[0].detail["failed"], true);
        // the failure arrives in a later poll than the stored grab
        let store = Store::memory().unwrap();
        let mut other = history_row(3, "grabbed", "2026-12-07T10:00:00Z", None);
        other["downloadId"] = "BB".into();
        store
            .insert_many(
                &arr_history(
                    &[rows[0].clone(), other],
                    true,
                    "radarr",
                    DateTime::<Utc>::MIN_UTC,
                )
                .unwrap(),
            )
            .unwrap();
        let rv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/history/since"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([history_row(
                2,
                "downloadFailed",
                "2026-12-07T00:30:00Z",
                None
            )])))
            .mount(&rv)
            .await;
        assert!(
            poll_radarr(&http(&rv), &store, since())
                .await
                .unwrap()
                .is_empty()
        );
        let stored = store
            .range(DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC)
            .unwrap();
        let failed: Vec<_> = stored.iter().map(|a| a.detail["failed"] == true).collect();
        assert_eq!(failed, [true, false]);
    }

    #[tokio::test]
    async fn upgrade_pair_split_across_polls_is_still_an_upgrade() {
        // the delete is 3 s before `since`, the import 2 s after: the collector reads
        // back far enough to see the delete, and returns only what is not older than since
        let rv = MockServer::start().await;
        let rows = json!([
            history_row(
                2,
                "movieFileDeleted",
                "2026-12-06T23:59:57Z",
                Some("Upgrade")
            ),
            history_row(3, "downloadFolderImported", "2026-12-07T00:00:02Z", None),
        ]);
        Mock::given(method("GET"))
            .and(path("/api/v3/history/since"))
            .and(query_param("date", "2026-12-06T23:55:00Z"))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&rv)
            .await;
        let a = poll_radarr(&http(&rv), &Store::memory().unwrap(), since())
            .await
            .unwrap();
        assert_eq!(kinds(&a), [Kind::Upgrade]);
    }

    #[tokio::test]
    async fn seerr_manual_request_marked_origin() {
        let se = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/request"))
            .and(query_param("take", "100"))
            .and(query_param("sort", "added"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(fixture("seerr_requests.json"), "application/json"),
            )
            .mount(&se)
            .await;
        let a = poll_seerr(&http(&se), since(), 1).await.unwrap();
        only_gets(&se).await;
        // the November request is older than `since`
        assert_eq!(a.len(), 3);
        assert!(a.iter().all(|x| x.kind == Kind::WatchlistAdd));
        assert_eq!(
            a[0].item,
            ItemKey::series(Some(1001), Some(2001), None, None)
        );
        assert_eq!(a[0].detail["origin"], "watchlist");
        assert_eq!(a[1].item, ItemKey::movie(Some(3001)));
        assert_eq!(a[1].detail["origin"], "seerr_manual");
        assert_eq!(a[1].source_ref, "seerr:4");
        assert_eq!(a[0].detail["requested_by"], 1);
        // another user's watchlist sync is automatic too, but not the owner's: out of scope
        assert_eq!(a[2].item, ItemKey::movie(Some(3003)));
        assert_eq!(a[2].detail["origin"], "other_user_watchlist");
        assert_eq!(a[2].detail["requested_by"], 2);
        // the same rows with user 2 as the owner flip the two auto requests
        let b = poll_seerr(&http(&se), since(), 2).await.unwrap();
        let origins: Vec<_> = b.iter().map(|x| x.detail["origin"].clone()).collect();
        assert_eq!(
            origins,
            ["other_user_watchlist", "seerr_manual", "watchlist"]
        );
    }
}
