//! qBittorrent recording proxy. Scryer's download client points here and sees only the
//! torrents it added: adds and every other write are recorded and applied to a virtual
//! view (SQLite), never sent to the real client. A row is the real torrent with the same
//! identity, else the stack's torrent adopted for it (`AdoptionMap`), else a synthetic
//! one stuck in `queuedDL`; hash, category and tags are always Scryer's, and paths under
//! the real downloads dir are shown under the shadow mount. A row whose stand-in (the
//! stack's torrent, or the same torrent the stack grabbed) has left the real client is not
//! listed at all, as qBittorrent lists a removed torrent.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use url::Url;

use super::allowlist::{BODY_LIMIT, Inject, Upstream, forward, strip_credentials};
use super::record::{Recorded, Recorder, Service};
use super::torrent::{magnet_hash, magnet_name, parse_torrent, sha1_hex};

/// Which stack torrent stands in for a Scryer grab of the same item: a different release,
/// or the same torrent when the stack grabbed it too (implemented by the checker's store).
pub trait AdoptionMap: Send + Sync {
    fn stack_hash_for(&self, scryer_hash: &str) -> Option<String>;
}

/// One torrent Scryer added.
#[derive(Debug, Clone, PartialEq)]
pub struct Add {
    /// qBittorrent's id for it (truncated v2 if any, else v1); what Scryer polls by.
    pub hash: String,
    pub v1: Option<String>,
    pub v2: Option<String>,
    pub name: String,
    pub category: String,
    pub tags: BTreeSet<String>,
    pub save_path: String,
    pub added_at: i64,
    pub size: u64,
}

pub struct QbitView {
    conn: Mutex<Connection>,
}

impl QbitView {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS adds(hash TEXT PRIMARY KEY, v1 TEXT, v2 TEXT, name TEXT NOT NULL,
                category TEXT NOT NULL, tags TEXT NOT NULL, save_path TEXT NOT NULL,
                added_at INTEGER NOT NULL, size INTEGER NOT NULL, deleted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS categories(name TEXT PRIMARY KEY, save_path TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS tags(name TEXT PRIMARY KEY);",
        )?;
        Ok(QbitView {
            conn: Mutex::new(conn),
        })
    }

    /// Stores an add; `false` when a live add already holds the hash (qBittorrent
    /// answers 409). A deleted one is replaced. Its category and tags come into being,
    /// as on the real client.
    pub fn add(&self, a: &Add) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let live: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM adds WHERE hash = ?1 AND deleted = 0",
                [&a.hash],
                |r| r.get(0),
            )
            .optional()?;
        if live.is_some() {
            return Ok(false);
        }
        put(&tx, a)?;
        ensure_category(&tx, &a.category)?;
        ensure_tags(&tx, &a.tags)?;
        tx.commit()?;
        Ok(true)
    }

    /// Live (not deleted) adds, oldest first.
    pub fn live(&self) -> Result<Vec<Add>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare(
            "SELECT hash, v1, v2, name, category, tags, save_path, added_at, size FROM adds
             WHERE deleted = 0 ORDER BY added_at, rowid",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Add {
                hash: r.get(0)?,
                v1: r.get(1)?,
                v2: r.get(2)?,
                name: r.get(3)?,
                category: r.get(4)?,
                tags: split_tags(&r.get::<_, String>(5)?),
                save_path: r.get(6)?,
                added_at: r.get(7)?,
                size: r.get::<_, i64>(8)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Torrent rows for every live add, oldest first, built over the real client's
    /// listing `real`. An add whose stack stand-in is not in `real` is left out: the stack
    /// removed it (after its import, or giving up), so nothing will ever back it, and a
    /// `queuedDL` placeholder would keep Scryer's download open for good. Scryer treats the
    /// absence as a torrent removed from the client.
    pub fn rows(&self, real: &[Value], adopt: &dyn AdoptionMap) -> Result<Vec<Value>> {
        Ok(self
            .live()?
            .iter()
            .filter_map(|a| match real_row(a, real, adopt) {
                Some(r) => Some(as_scryers(r, a)),
                None if stand_in(a, adopt).is_some() => None,
                None => Some(synthetic(a)),
            })
            .collect())
    }

    /// Applies a write Scryer sent; anything without a virtual effect is a no-op.
    fn apply(&self, endpoint: &str, f: &Form) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let hashes = f.get("hashes");
        let tags = split_tags(f.get("tags"));
        let category = f.get("category");
        match endpoint {
            "delete" => update(&tx, hashes, |_| false)?,
            "setCategory" => {
                ensure_category(&tx, category)?;
                update(&tx, hashes, |a| {
                    a.category = category.to_string();
                    true
                })?
            }
            "addTags" => {
                ensure_tags(&tx, &tags)?;
                update(&tx, hashes, |a| {
                    a.tags.extend(tags.iter().cloned());
                    true
                })?
            }
            // No tags named: all of them (qBittorrent's removeTags).
            "removeTags" => update(&tx, hashes, |a| {
                a.tags.retain(|t| !tags.is_empty() && !tags.contains(t));
                true
            })?,
            "createTags" => ensure_tags(&tx, &tags)?,
            "deleteTags" => {
                for t in &tags {
                    tx.execute("DELETE FROM tags WHERE name = ?1", [t])?;
                }
                update(&tx, "all", |a| {
                    a.tags.retain(|t| !tags.contains(t));
                    true
                })?
            }
            "createCategory" | "editCategory" => {
                tx.execute(
                    "INSERT INTO categories(name, save_path) VALUES (?1, ?2)
                     ON CONFLICT(name) DO UPDATE SET save_path = excluded.save_path",
                    params![category, f.get("savePath")],
                )?;
            }
            "removeCategories" => {
                for c in f.get("categories").split('\n').map(str::trim) {
                    tx.execute("DELETE FROM categories WHERE name = ?1", [c])?;
                    tx.execute("UPDATE adds SET category = '' WHERE category = ?1", [c])?;
                }
            }
            _ => {}
        }
        tx.commit()?;
        Ok(())
    }

    /// `{name: {name, savePath}}`, as qBittorrent's `torrents/categories`.
    pub fn categories(&self) -> Result<Value> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT name, save_path FROM categories ORDER BY name")?;
        let mut out = Map::new();
        for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (name, save) = row?;
            out.insert(name.clone(), json!({"name": name, "savePath": save}));
        }
        Ok(Value::Object(out))
    }

    pub fn tags(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT name FROM tags ORDER BY name")?;
        Ok(st
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

fn put(tx: &rusqlite::Transaction, a: &Add) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT OR REPLACE INTO adds(hash, v1, v2, name, category, tags, save_path, added_at, size, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0)",
        params![
            a.hash,
            a.v1,
            a.v2,
            a.name,
            a.category,
            a.tags.iter().cloned().collect::<Vec<_>>().join(","),
            a.save_path,
            a.added_at,
            a.size as i64
        ],
    )
}

/// Rewrites the live adds named by `hashes` (`|`-separated, or `all`); `f` returning
/// false deletes the add.
fn update(tx: &rusqlite::Transaction, hashes: &str, f: impl Fn(&mut Add) -> bool) -> Result<()> {
    let wanted: BTreeSet<String> = hashes
        .split('|')
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let all = wanted.contains("all");
    let mut st = tx.prepare(
        "SELECT hash, v1, v2, name, category, tags, save_path, added_at, size FROM adds WHERE deleted = 0",
    )?;
    let adds: Vec<Add> = st
        .query_map([], |r| {
            Ok(Add {
                hash: r.get(0)?,
                v1: r.get(1)?,
                v2: r.get(2)?,
                name: r.get(3)?,
                category: r.get(4)?,
                tags: split_tags(&r.get::<_, String>(5)?),
                save_path: r.get(6)?,
                added_at: r.get(7)?,
                size: r.get::<_, i64>(8)? as u64,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    for mut a in adds.into_iter().filter(|a| all || wanted.contains(&a.hash)) {
        if f(&mut a) {
            put(tx, &a)?;
        } else {
            tx.execute("UPDATE adds SET deleted = 1 WHERE hash = ?1", [&a.hash])?;
        }
    }
    Ok(())
}

fn ensure_category(tx: &rusqlite::Transaction, c: &str) -> rusqlite::Result<()> {
    if !c.is_empty() {
        tx.execute(
            "INSERT OR IGNORE INTO categories(name, save_path) VALUES (?1, '')",
            [c],
        )?;
    }
    Ok(())
}

fn ensure_tags(tx: &rusqlite::Transaction, tags: &BTreeSet<String>) -> rusqlite::Result<()> {
    for t in tags {
        tx.execute("INSERT OR IGNORE INTO tags(name) VALUES (?1)", [t])?;
    }
    Ok(())
}

fn split_tags(s: &str) -> BTreeSet<String> {
    s.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

fn norm(v: &Value) -> String {
    v.as_str().unwrap_or("").trim().to_ascii_lowercase()
}

/// The real torrent standing behind `a`: the same torrent (by qBittorrent id, v1 or v2
/// hash), else the stack's torrent adopted for it.
fn real_row<'r>(a: &Add, real: &'r [Value], adopt: &dyn AdoptionMap) -> Option<&'r Value> {
    let same = |r: &&Value| {
        norm(&r["hash"]) == a.hash
            || a.v1
                .as_ref()
                .is_some_and(|v1| norm(&r["infohash_v1"]) == *v1)
            || a.v2
                .as_ref()
                .is_some_and(|v2| norm(&r["infohash_v2"]) == *v2)
    };
    real.iter().find(same).or_else(|| {
        let stack = stand_in(a, adopt)?;
        real.iter().find(|r| norm(&r["hash"]) == stack)
    })
}

/// The stack torrent adopted for `a`, lowercased; only a 40-hex torrent hash: the stack's
/// download ids are unfiltered, and a usenet job id never stands in for a torrent.
fn stand_in(a: &Add, adopt: &dyn AdoptionMap) -> Option<String> {
    let h = adopt.stack_hash_for(&a.hash)?.to_ascii_lowercase();
    (h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// The `torrents/info` fields Scryer's qBittorrent plugin reads (`QbTorrent` in
/// scryer-plugins `download_clients/qbittorrent/src/lib.rs`, 614b82086). Nothing else
/// of a real row is shown: `tracker`, `magnet_uri` and the like carry private-tracker
/// passkeys.
const TORRENT_FIELDS: &[&str] = &[
    "hash",
    "infohash_v1",
    "infohash_v2",
    "name",
    "state",
    "category",
    "save_path",
    "content_path",
    "size",
    "total_size",
    "amount_left",
    "eta",
    "progress",
    "completion_on",
    "added_on",
    "tags",
    "uploaded",
    "downloaded",
    "upspeed",
    "dlspeed",
    "ratio",
    "seeding_time",
    "private",
    "ratio_limit",
    "seeding_time_limit",
    "inactive_seeding_time_limit",
    "last_activity",
];

/// A real row presented as Scryer's torrent: the allowlisted fields, its identity,
/// category and tags.
fn as_scryers(row: &Value, a: &Add) -> Value {
    let mut row = Value::Object(
        TORRENT_FIELDS
            .iter()
            .filter_map(|k| Some((k.to_string(), row.get(*k)?.clone())))
            .collect(),
    );
    if let Some(o) = row.as_object_mut() {
        o.insert("hash".into(), json!(a.hash));
        o.insert(
            "infohash_v1".into(),
            json!(a.v1.clone().unwrap_or_default()),
        );
        o.insert(
            "infohash_v2".into(),
            json!(a.v2.clone().unwrap_or_default()),
        );
        o.insert("category".into(), json!(a.category));
        o.insert(
            "tags".into(),
            json!(a.tags.iter().cloned().collect::<Vec<_>>().join(", ")),
        );
    }
    row
}

/// A torrent nobody is downloading: queued, nothing done.
fn synthetic(a: &Add) -> Value {
    as_scryers(
        &json!({
            "name": a.name, "state": "queuedDL", "progress": 0.0, "dlspeed": 0, "upspeed": 0,
            "size": a.size, "total_size": a.size, "amount_left": a.size, "downloaded": 0,
            "uploaded": 0, "ratio": 0.0, "eta": 8640000, "added_on": a.added_at,
            "completion_on": -1, "seeding_time": 0, "save_path": a.save_path,
            "content_path": format!("{}/{}", a.save_path.trim_end_matches('/'), a.name),
        }),
        a,
    )
}

pub struct QbitState {
    pub client: Upstream,
    pub base: Url,
    pub inject: Inject,
    pub rec: Arc<Recorder>,
    pub view: QbitView,
    pub adopt: Arc<dyn AdoptionMap>,
    /// The real client's downloads dir and where Scryer sees it (`/downloads` ->
    /// `/shadow/torrent/downloads`).
    pub real_downloads: String,
    pub shadow_downloads: String,
}

impl QbitState {
    /// Top-level string fields under the real downloads dir, moved under the shadow one
    /// (on a path-segment boundary).
    fn map_paths(&self, v: &mut Value) {
        let real = self.real_downloads.trim_end_matches('/');
        let Some(o) = v.as_object_mut() else { return };
        for val in o.values_mut() {
            if let Some(rest) = val.as_str().and_then(|s| s.strip_prefix(real))
                && (rest.is_empty() || rest.starts_with('/'))
            {
                *val = json!(format!(
                    "{}{rest}",
                    self.shadow_downloads.trim_end_matches('/')
                ));
            }
        }
    }
}

/// The router Task 11 mounts at `/qbit`; it answers every path itself.
pub fn qbit_router(state: Arc<QbitState>) -> Router {
    Router::new()
        .fallback(handle)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(state)
}

async fn handle(State(s): State<Arc<QbitState>>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let res = match path.as_str() {
        "/api/v2/torrents/add" => add(&s, req).await,
        "/api/v2/torrents/info" => info(&s, req).await,
        "/api/v2/torrents/categories" => s.view.categories().map(|c| axum::Json(c).into_response()),
        "/api/v2/torrents/tags" => s.view.tags().map(|t| axum::Json(t).into_response()),
        // The reads Scryer's qBittorrent plugin makes; the login is the guard's.
        "/api/v2/app/version" | "/api/v2/app/preferences" => Ok(passthrough(&s, req).await),
        _ => write(&s, req).await,
    };
    res.unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())
}

/// Query plus urlencoded body fields, as qBittorrent reads them (first value wins).
struct Form(Vec<(String, String)>);

impl Form {
    fn get(&self, k: &str) -> &str {
        self.0
            .iter()
            .find(|(key, _)| key == k)
            .map_or("", |(_, v)| v.as_str())
    }
    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(key, _)| key == k)
    }
}

/// The caller's fields, the raw text of them for the record, and the raw body.
async fn read_form(req: Request) -> Result<(Form, String, Bytes)> {
    let query = req.uri().query().unwrap_or("").to_string();
    let body = axum::body::to_bytes(req.into_body(), BODY_LIMIT).await?;
    let raw = [
        query.as_str(),
        std::str::from_utf8(&body).unwrap_or("").trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("&");
    let fields = url::form_urlencoded::parse(raw.as_bytes())
        .into_owned()
        .collect();
    Ok((Form(fields), raw, body))
}

fn record(
    s: &QbitState,
    path: &str,
    method: &str,
    query: String,
    body: &[u8],
    note: &str,
) -> Result<u64> {
    s.rec.record(&Recorded {
        at: chrono::Utc::now(),
        service: Service::Qbit,
        method: method.into(),
        path: path.into(),
        query,
        body_sha1: (!body.is_empty()).then(|| sha1_hex(body)),
        note: note.into(),
    })
}

/// Any call the proxy does not serve: recorded (with its fields, so the checker sees
/// `hashes` and `deleteFiles`), applied to the view, answered 200 empty. A write that
/// cannot be recorded is not applied.
async fn write(s: &QbitState, req: Request) -> Result<Response> {
    let (path, method) = (req.uri().path().to_string(), req.method().to_string());
    let (form, raw, body) = read_form(req).await?;
    record(s, &path, &method, raw, &body, "write")?;
    if let Some(endpoint) = path.strip_prefix("/api/v2/torrents/") {
        s.view.apply(endpoint, &form)?;
    }
    Ok(StatusCode::OK.into_response())
}

/// `torrents/add`: hashes from every uploaded file and every magnet; never forwarded.
async fn add(s: &QbitState, req: Request) -> Result<Response> {
    let is_multipart = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("multipart/"));
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, BODY_LIMIT).await?;
    let mut fields = Vec::new();
    let mut files = Vec::new();
    if is_multipart {
        let rebuilt = Request::from_parts(parts.clone(), Body::from(body.clone()));
        let mut mp = Multipart::from_request(rebuilt, &())
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        while let Some(field) = mp.next_field().await? {
            let name = field.name().unwrap_or("").to_string();
            if field.file_name().is_some() || name == "torrents" {
                files.push(field.bytes().await?);
            } else {
                fields.push((name, field.text().await?));
            }
        }
    } else {
        let raw = std::str::from_utf8(&body).unwrap_or("").trim();
        fields = url::form_urlencoded::parse(raw.as_bytes())
            .into_owned()
            .collect();
    }
    let form = Form(fields);
    let now = chrono::Utc::now().timestamp();
    let base = Add {
        hash: String::new(),
        v1: None,
        v2: None,
        name: form.get("rename").to_string(),
        category: form.get("category").to_string(),
        tags: split_tags(form.get("tags")),
        save_path: match form.get("savepath") {
            "" => s.shadow_downloads.clone(),
            p => p.to_string(),
        },
        added_at: now,
        size: 0,
    };
    let mut adds = Vec::new();
    let mut note = "add";
    for f in &files {
        match parse_torrent(f) {
            Ok(m) => adds.push(Add {
                hash: m.id(),
                name: if base.name.is_empty() {
                    m.name
                } else {
                    base.name.clone()
                },
                v1: m.v1,
                v2: m.v2,
                size: m.size,
                ..base.clone()
            }),
            Err(_) => note = "add_invalid",
        }
    }
    for u in form
        .get("urls")
        .lines()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        match magnet_hash(u) {
            Some(h) => adds.push(Add {
                hash: h.clone(),
                v1: Some(h),
                name: if base.name.is_empty() {
                    magnet_name(u).unwrap_or_default()
                } else {
                    base.name.clone()
                },
                ..base.clone()
            }),
            // Scryer uploads bytes; a URL add would mean a plugin change worth seeing.
            None if u.starts_with("http://") || u.starts_with("https://") => {
                note = "url_add_unsupported"
            }
            None => note = "add_invalid",
        }
    }
    let mut query: Vec<String> = form
        .0
        .iter()
        .map(|(k, v)| {
            // A gateway link carries the gateway token: dropped before it is stored.
            let v = match k.as_str() {
                "urls" => v
                    .lines()
                    .map(|u| match u.split_once('?') {
                        Some((base, q)) => format!("{base}?{}", strip_credentials(q)),
                        None => u.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => v.clone(),
            };
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair(k, &v)
                .finish()
        })
        .collect();
    query.extend(adds.iter().map(|a| format!("hash={}", a.hash)));
    record(
        s,
        parts.uri.path(),
        parts.method.as_str(),
        query.join("&"),
        &body,
        note,
    )?;
    // 409, as qBittorrent 5 answers an add that added nothing: the plugin reads any
    // status below 400 as accepted and would then poll for a torrent that never comes.
    if note != "add" {
        return Ok((StatusCode::CONFLICT, "Fails.").into_response());
    }
    let mut added = 0;
    for a in &adds {
        added += usize::from(s.view.add(a)?);
    }
    Ok(match added {
        0 => (StatusCode::CONFLICT, "Fails.").into_response(),
        _ => "Ok.".into_response(),
    })
}

/// The real client's whole listing, through `forward` (the gateway's credential, GET).
/// `Err(response)` hands an upstream failure back to Scryer as is: synthetic rows in its
/// place would flip every real torrent to `queuedDL`.
// ponytail: unfiltered listing per poll; filter by hashes if the real client grows huge.
async fn real_listing(s: &QbitState) -> Result<std::result::Result<Vec<Value>, Response>> {
    let req = Request::get("/api/v2/torrents/info").body(Body::empty())?;
    let res = forward(&s.client, &s.base, &s.inject, &s.rec, req).await;
    if !res.status().is_success() {
        return Ok(Err(res));
    }
    let body = axum::body::to_bytes(res.into_body(), BODY_LIMIT).await?;
    match serde_json::from_slice(&body) {
        Ok(v) => Ok(Ok(v)),
        Err(e) => Ok(Err((
            StatusCode::BAD_GATEWAY,
            format!("upstream torrents/info: {e}"),
        )
            .into_response())),
    }
}

/// `torrents/info` over Scryer's adds, with qBittorrent's `hashes`, `category`, `tag`,
/// `filter` (`completed`; other filters pass all), `sort`, `reverse`.
// ponytail: `limit`/`offset` and filters other than `completed` ignored; the plugin uses neither.
async fn info(s: &QbitState, req: Request) -> Result<Response> {
    let (q, _, _) = read_form(req).await?;
    if s.view.live()?.is_empty() {
        return Ok(axum::Json(json!([])).into_response());
    }
    let real = match real_listing(s).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let mut rows = s.view.rows(&real, s.adopt.as_ref())?;
    rows.iter_mut().for_each(|r| s.map_paths(r));
    let hashes: Vec<String> = q
        .get("hashes")
        .split('|')
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    rows.retain(|r| {
        (!q.has("hashes") || hashes.iter().any(|h| h == "all" || *h == norm(&r["hash"])))
            && (!q.has("category") || r["category"] == q.get("category"))
            && (!q.has("tag")
                || match q.get("tag") {
                    "" => r["tags"] == "",
                    t => split_tags(r["tags"].as_str().unwrap_or("")).contains(t),
                })
            && (q.get("filter") != "completed" || r["progress"].as_f64().unwrap_or(0.0) >= 1.0)
    });
    if q.has("sort") {
        let key = q.get("sort");
        rows.sort_by(|a, b| match (a[key].as_f64(), b[key].as_f64()) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            _ => a[key]
                .as_str()
                .unwrap_or("")
                .cmp(b[key].as_str().unwrap_or("")),
        });
        if q.get("reverse") == "true" {
            rows.reverse();
        }
    }
    Ok(axum::Json(rows).into_response())
}

/// `app/version`, `app/preferences` from the real client (GET only,
/// via `forward`); preferences paths shown under the shadow mount.
async fn passthrough(s: &QbitState, req: Request) -> Response {
    let prefs = req.uri().path().ends_with("/preferences");
    let res = forward(&s.client, &s.base, &s.inject, &s.rec, req).await;
    if !prefs || !res.status().is_success() {
        return res;
    }
    let (parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(mut v) => {
            s.map_paths(&mut v);
            axum::Json(v).into_response()
        }
        Err(_) => Response::from_parts(parts, Body::from(bytes)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::allowlist::{Inject, upstream_client};
    use crate::gateway::record::{Recorder, Service};
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode};
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use tower::ServiceExt;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct Adopt(HashMap<String, String>);
    impl AdoptionMap for Adopt {
        fn stack_hash_for(&self, scryer_hash: &str) -> Option<String> {
            self.0.get(scryer_hash).cloned()
        }
    }

    struct Fx {
        up: MockServer,
        app: Router,
        rec: Arc<Recorder>,
        _dir: tempfile::TempDir,
    }

    /// The gateway mounted at `/qbit` in front of a fake real qBittorrent holding `real`.
    /// Its login answers as 5.2+ does: 204, empty body, cookie `QBT_SID_<port>` (the
    /// login tests in allowlist.rs keep 5.1's 200 `Ok.` and `SID`).
    async fn fx(real: Value, adopt: &[(&str, &str)]) -> Fx {
        let up = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(204)
                    .insert_header("set-cookie", "QBT_SID_8080=gw; HttpOnly; path=/"),
            )
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/torrents/info"))
            .and(header("cookie", "QBT_SID_8080=gw"))
            .respond_with(ResponseTemplate::new(200).set_body_json(real))
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/app/preferences"))
            .and(header("cookie", "QBT_SID_8080=gw"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"save_path": "/downloads/", "temp_path": "/downloads2/tmp", "queueing_enabled": true}),
            ))
            .mount(&up)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::open(&dir.path().join("rec.db")).unwrap());
        let state = QbitState {
            client: upstream_client(),
            base: url::Url::parse(&up.uri()).unwrap(),
            inject: Inject::qbit("u", "p"),
            rec: rec.clone(),
            view: QbitView::open(&dir.path().join("qbit.db")).unwrap(),
            adopt: Arc::new(Adopt(
                adopt
                    .iter()
                    .map(|(a, b)| (a.to_string(), b.to_string()))
                    .collect(),
            )),
            real_downloads: "/downloads".into(),
            shadow_downloads: "/shadow/torrent/downloads".into(),
        };
        let app = Router::new().nest("/qbit", qbit_router(Arc::new(state)));
        Fx {
            up,
            app,
            rec,
            _dir: dir,
        }
    }

    impl Fx {
        async fn call(
            &self,
            m: Method,
            uri: &str,
            ctype: &str,
            body: Vec<u8>,
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let mut b = Request::builder().method(m).uri(format!("/qbit{uri}"));
            if !ctype.is_empty() {
                b = b.header("content-type", ctype);
            }
            let res = self
                .app
                .clone()
                .oneshot(b.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            let (parts, body) = res.into_parts();
            (
                parts.status,
                parts.headers,
                to_bytes(body, 64 << 20).await.unwrap().to_vec(),
            )
        }
        async fn get_json(&self, uri: &str) -> Value {
            let (s, _, b) = self.call(Method::GET, uri, "", vec![]).await;
            assert_eq!(s, StatusCode::OK, "{uri}: {}", String::from_utf8_lossy(&b));
            serde_json::from_slice(&b).unwrap()
        }
        async fn form(&self, uri: &str, form: &str) -> (StatusCode, Vec<u8>) {
            let (s, _, b) = self
                .call(
                    Method::POST,
                    uri,
                    "application/x-www-form-urlencoded",
                    form.as_bytes().to_vec(),
                )
                .await;
            (s, b)
        }
        /// Scryer's multipart add of one .torrent file.
        async fn add(&self, torrent: &[u8], category: &str) -> (StatusCode, Vec<u8>) {
            let mut body = Vec::new();
            for (name, value) in [
                ("category", category),
                ("tags", "t1,t2"),
                ("savepath", "/shadow/torrent/downloads/tv"),
                ("stopped", "false"),
            ] {
                body.extend(format!("--XyZ\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
            }
            body.extend(b"--XyZ\r\nContent-Disposition: form-data; name=\"torrents\"; filename=\"x.torrent\"\r\nContent-Type: application/x-bittorrent\r\n\r\n");
            body.extend(torrent);
            body.extend(b"\r\n--XyZ--\r\n");
            let (s, _, b) = self
                .call(
                    Method::POST,
                    "/api/v2/torrents/add",
                    "multipart/form-data; boundary=XyZ",
                    body,
                )
                .await;
            (s, b)
        }
        /// Real qBittorrent saw reads only (and the gateway's own login).
        async fn assert_only_reads(&self) {
            for r in self.up.received_requests().await.unwrap() {
                let (m, p) = (r.method.as_str(), r.url.path());
                // Only allowlisted GETs, plus the gateway's own POST login.
                assert!(
                    (m == "GET"
                        && super::super::allowlist::allowed(Service::Qbit, &Method::GET, p))
                        || (m == "POST" && p == "/api/v2/auth/login"),
                    "{} {} reached the real client",
                    r.method,
                    r.url.path()
                );
            }
        }
        async fn upstream_calls(&self) -> usize {
            self.up.received_requests().await.unwrap().len()
        }
    }

    fn torrent(name: &str, len: u64) -> (Vec<u8>, String) {
        let info = format!(
            "d6:lengthi{len}e4:name{}:{name}12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAe",
            name.len()
        );
        let t = format!("d4:info{info}e").into_bytes();
        let h = crate::gateway::torrent::info_hash(&t).unwrap();
        (t, h)
    }

    fn real_row(hash: &str, name: &str) -> Value {
        json!({
            "hash": hash, "infohash_v1": hash, "infohash_v2": "", "name": name,
            "state": "stalledUP", "progress": 1.0, "category": "tv-sonarr", "tags": "sonarr",
            "save_path": "/downloads/complete", "content_path": format!("/downloads/complete/{name}"),
            "download_path": "/downloads2/incomplete", "size": 99, "amount_left": 0, "added_on": 5
        })
    }

    #[tokio::test]
    async fn add_is_recorded_not_forwarded() {
        let f = fx(json!([]), &[]).await;
        let (t, h) = torrent("Show.S01E01.mkv", 700);
        assert_eq!(
            f.add(&t, "scryer-shadow").await,
            (StatusCode::OK, b"Ok.".to_vec())
        );
        // qBittorrent 5 answers an add that added nothing (already held) with 409.
        assert_eq!(f.add(&t, "scryer-shadow").await.0, StatusCode::CONFLICT);
        let magnet = "magnet:?xt=urn:btih:000102030405060708090a0b0c0d0e0f10111213&dn=Movie";
        let (s, b) = f
            .form(
                "/api/v2/torrents/add",
                &format!(
                    "urls={}&category=scryer-shadow",
                    url::form_urlencoded::byte_serialize(magnet.as_bytes()).collect::<String>()
                ),
            )
            .await;
        assert_eq!((s, b), (StatusCode::OK, b"Ok.".to_vec()));
        // A gateway link carries the gateway token (Torznab rewrite): never stored.
        let (s, b) = f
            .form(
                "/api/v2/torrents/add",
                "urls=http%3A%2F%2Fgw%2Fprowlarr%2F7%2Fdownload%3Flink%3DA%26apikey%3DGWTOKEN-q",
            )
            .await;
        assert_eq!((s, b), (StatusCode::CONFLICT, b"Fails.".to_vec()));
        // A season pack's .torrent runs to megabytes: past axum's 2 MiB default limit.
        let pieces = vec![b'P'; 3 << 20];
        let mut big = format!(
            "d4:infod6:lengthi1e4:name3:big12:piece lengthi16384e6:pieces{}:",
            pieces.len()
        )
        .into_bytes();
        big.extend(&pieces);
        big.extend(b"ee");
        assert_eq!(
            f.add(&big, "scryer-shadow").await,
            (StatusCode::OK, b"Ok.".to_vec())
        );
        assert_eq!(
            f.upstream_calls().await,
            0,
            "an add never reaches the real client"
        );

        let recs = f.rec.after(0, 10).unwrap();
        let notes: Vec<_> = recs.iter().map(|(_, r)| r.note.as_str()).collect();
        assert_eq!(notes, ["add", "add", "add", "url_add_unsupported", "add"]);
        assert!(
            recs.iter()
                .all(|(_, r)| r.service == Service::Qbit && r.path == "/api/v2/torrents/add")
        );
        assert!(
            recs[0].1.query.contains(&format!("hash={h}")),
            "{}",
            recs[0].1.query
        );
        assert!(recs[0].1.query.contains("category=scryer-shadow"));
        assert!(
            recs.iter().all(|(_, r)| !r.query.contains("GWTOKEN")),
            "{recs:?}"
        );
        assert!(recs[3].1.query.contains("link%3DA"), "{}", recs[3].1.query);
        assert!(recs[0].1.body_sha1.is_some());
        assert!(
            recs[2]
                .1
                .query
                .contains("hash=000102030405060708090a0b0c0d0e0f10111213")
        );
        let rows = f.get_json("/api/v2/torrents/info").await;
        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert_eq!(rows[1]["name"], "Movie");
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn info_shows_real_row_for_same_hash_with_mapped_paths() {
        let (t, h) = torrent("Show.S01E01.mkv", 99);
        let mut row = real_row(&h, "Show.S01E01.mkv");
        row["content_path"] = json!("/downloads2/incomplete/Show.S01E01.mkv");
        let f = fx(json!([row, real_row("ffff", "Other")]), &[]).await;
        f.add(&t, "scryer-shadow").await;
        let rows = f
            .get_json("/api/v2/torrents/info?sort=added_on&reverse=true&filter=all")
            .await;
        assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
        let r = &rows[0];
        assert_eq!(r["hash"], h.as_str());
        assert_eq!(r["state"], "stalledUP");
        assert_eq!(r["category"], "scryer-shadow");
        assert_eq!(r["tags"], "t1, t2");
        assert_eq!(r["save_path"], "/shadow/torrent/downloads/complete");
        assert_eq!(
            r["content_path"], "/downloads2/incomplete/Show.S01E01.mkv",
            "prefix matches on a segment boundary"
        );
        assert_eq!(
            r["download_path"],
            Value::Null,
            "not a field the plugin reads"
        );
        assert_eq!(
            f.get_json("/api/v2/torrents/info?filter=completed")
                .await
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let prefs = f.get_json("/api/v2/app/preferences").await;
        assert_eq!(prefs["save_path"], "/shadow/torrent/downloads/");
        assert_eq!(prefs["temp_path"], "/downloads2/tmp");
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn two_adds_adopting_one_stack_torrent_are_two_rows() {
        // Scryer's grabs of two episodes, both held by the stack's season pack.
        let (t1, h1) = torrent("Show.S01E01.1080p.mkv", 98);
        let (t2, h2) = torrent("Show.S01E02.1080p.mkv", 99);
        let stack = "aaaa000000000000000000000000000000000000";
        let f = fx(
            json!([real_row(stack, "Show.S01.720p")]),
            &[(&h1, stack), (&h2, stack)],
        )
        .await;
        f.add(&t1, "scryer-shadow").await;
        f.add(&t2, "scryer-shadow").await;
        let rows = f.get_json("/api/v2/torrents/info").await;
        let mut hashes: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|r| format!("{} {}", r["hash"].as_str().unwrap(), r["state"]))
            .collect();
        hashes.sort();
        let mut want = vec![format!("{h1} \"stalledUP\""), format!("{h2} \"stalledUP\"")];
        want.sort();
        assert_eq!(hashes, want);
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn info_shows_adopted_stack_row_under_scryer_hash() {
        let (t, h) = torrent("Show.S01E01.1080p.mkv", 99);
        let stack = "aaaa000000000000000000000000000000000000";
        let f = fx(
            json!([real_row(stack, "Show.S01E01.720p.mkv")]),
            &[(&h, stack)],
        )
        .await;
        f.add(&t, "scryer-shadow").await;
        let rows = f
            .get_json(&format!("/api/v2/torrents/info?hashes={h}"))
            .await;
        assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
        assert_eq!(rows[0]["hash"], h.as_str());
        assert_eq!(rows[0]["infohash_v1"], h.as_str());
        assert_eq!(rows[0]["state"], "stalledUP");
        assert_eq!(
            rows[0]["content_path"],
            "/shadow/torrent/downloads/complete/Show.S01E01.720p.mkv"
        );
        assert_eq!(rows[0]["category"], "scryer-shadow");
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn stand_in_gone_from_the_real_client_is_gone_not_queued() {
        let (t1, h1) = torrent("Show.S01E01.1080p.mkv", 99);
        let (t2, h2) = torrent("Show.S01E02.1080p.mkv", 99);
        let (t3, h3) = torrent("Show.S01E03.1080p.mkv", 99);
        let stack = "aaaa000000000000000000000000000000000000";
        // h1's stand-in is a different stack torrent, h2's the same torrent; the stack has
        // removed both. h3 the stack never grabbed.
        let f = fx(
            json!([real_row("bbbb", "Unrelated")]),
            &[(&h1, stack), (&h2, &h2)],
        )
        .await;
        for t in [&t1, &t2, &t3] {
            f.add(t, "scryer-shadow").await;
        }
        let rows = f.get_json("/api/v2/torrents/info").await;
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            (rows[0]["hash"].as_str(), rows[0]["state"].as_str()),
            (Some(h3.as_str()), Some("queuedDL"))
        );
        assert!(
            f.get_json(&format!("/api/v2/torrents/info?hashes={h1}|{h2}"))
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn a_usenet_download_id_is_no_stand_in() {
        let (t, h) = torrent("Show.S01E04.1080p.mkv", 99);
        let f = fx(json!([]), &[(&h, "SABnzbd_nzo_synthetic01")]).await;
        f.add(&t, "scryer-shadow").await;
        let rows = f.get_json("/api/v2/torrents/info").await;
        assert_eq!(rows[0]["state"], "queuedDL", "{rows}");
    }

    #[tokio::test]
    async fn info_shows_synthetic_queued_row_otherwise() {
        let (t, h) = torrent("Movie.2020.mkv", 4096);
        let f = fx(json!([real_row("bbbb", "Unrelated")]), &[]).await;
        f.add(&t, "scryer-shadow").await;
        let rows = f.get_json("/api/v2/torrents/info").await;
        let r = &rows[0];
        assert_eq!(r["hash"], h.as_str());
        assert_eq!(r["name"], "Movie.2020.mkv");
        assert_eq!(r["state"], "queuedDL");
        assert_eq!(r["progress"], 0.0);
        assert_eq!(r["dlspeed"], 0);
        assert_eq!(
            (r["size"].clone(), r["amount_left"].clone()),
            (json!(4096), json!(4096))
        );
        assert_eq!(r["eta"], 8640000);
        assert_eq!(r["save_path"], "/shadow/torrent/downloads/tv");
        assert_eq!(r["category"], "scryer-shadow");
        assert!(
            f.get_json("/api/v2/torrents/info?filter=completed")
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            f.get_json("/api/v2/torrents/info?category=other")
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn delete_hides_row_and_is_not_forwarded() {
        let (t, h) = torrent("Show.S01E02.mkv", 10);
        let f = fx(json!([real_row(&h, "Show.S01E02.mkv")]), &[]).await;
        f.add(&t, "scryer-shadow").await;
        let (s, b) = f
            .form(
                "/api/v2/torrents/delete",
                &format!("hashes={h}&deleteFiles=true"),
            )
            .await;
        assert_eq!((s, b.is_empty()), (StatusCode::OK, true));
        assert!(
            f.get_json("/api/v2/torrents/info")
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
        let recs = f.rec.after(1, 10).unwrap();
        assert_eq!(recs[0].1.path, "/api/v2/torrents/delete");
        assert_eq!(recs[0].1.note, "write");
        assert!(recs[0].1.query.contains("deleteFiles=true"));
        // A deleted torrent can be added again, like on the real client.
        assert_eq!(f.add(&t, "scryer-shadow").await.0, StatusCode::OK);
        f.assert_only_reads().await;
    }

    #[tokio::test]
    #[should_panic(expected = "GET /api/v2/torrents/delete reached the real client")]
    async fn assert_only_reads_catches_a_write_sent_as_get() {
        let f = fx(json!([]), &[]).await;
        let _ = reqwest::get(format!("{}/api/v2/torrents/delete?hashes=all", f.up.uri())).await;
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn v5_stop_start_and_poll_deletetags_are_recorded() {
        let (t, h) = torrent("Show.S01E03.mkv", 10);
        let f = fx(json!([]), &[]).await;
        f.add(&t, "scryer-shadow").await;
        for (p, form) in [
            ("/api/v2/torrents/stop", format!("hashes={h}")),
            ("/api/v2/torrents/start", format!("hashes={h}")),
            ("/api/v2/torrents/createTags", "tags=imported".to_string()),
            (
                "/api/v2/torrents/addTags",
                format!("hashes={h}&tags=imported"),
            ),
            (
                "/api/v2/torrents/setCategory",
                format!("hashes={h}&category=done"),
            ),
            ("/api/v2/torrents/deleteTags", "tags=t1,legacy".to_string()),
        ] {
            assert_eq!(f.form(p, &form).await, (StatusCode::OK, vec![]), "{p}");
        }
        let recs = f.rec.after(1, 10).unwrap();
        let paths: Vec<_> = recs
            .iter()
            .map(|(_, r)| r.path.rsplit('/').next().unwrap().to_string())
            .collect();
        assert_eq!(
            paths,
            [
                "stop",
                "start",
                "createTags",
                "addTags",
                "setCategory",
                "deleteTags"
            ]
        );
        let row = &f.get_json("/api/v2/torrents/info").await[0];
        assert_eq!(
            (row["category"].as_str(), row["tags"].as_str()),
            (Some("done"), Some("imported, t2"))
        );
        assert_eq!(
            f.get_json("/api/v2/torrents/tags").await,
            json!(["imported", "t2"])
        );
        assert_eq!(
            f.get_json("/api/v2/torrents/categories").await,
            json!({
                "done": {"name": "done", "savePath": ""},
                "scryer-shadow": {"name": "scryer-shadow", "savePath": ""}
            })
        );
        // The only upstream call is the info listing; no write reached it.
        f.assert_only_reads().await;
    }

    /// Private trackers (TrackerA, RuTracker, TrackerB) put a passkey in the announce URL:
    /// no endpoint shows Scryer a real tracker URL, whatever the real client answers.
    #[tokio::test]
    async fn tracker_passkeys_never_reach_scryer() {
        let (t, h) = torrent("Show.S01E04.mkv", 10);
        let ann = "http://tracker.test/ann?passkey=SECRET";
        let mut row = real_row(&h, "Show.S01E04.mkv");
        row["tracker"] = json!(ann);
        row["magnet_uri"] = json!(format!("magnet:?xt=urn:btih:{h}&tr={ann}"));
        row["comment"] = json!(ann);
        let f = fx(json!([row]), &[]).await;
        for p in ["properties", "trackers", "files", "webseeds", "export"] {
            Mock::given(method("GET"))
                .and(path(format!("/api/v2/torrents/{p}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"url": ann}])))
                .mount(&f.up)
                .await;
        }
        f.add(&t, "scryer-shadow").await;
        let mut seen = String::new();
        for p in [
            "/api/v2/torrents/info".to_string(),
            format!("/api/v2/torrents/info?hashes={h}"),
            format!("/api/v2/torrents/properties?hash={h}"),
            format!("/api/v2/torrents/trackers?hash={h}"),
            format!("/api/v2/torrents/files?hash={h}"),
            format!("/api/v2/torrents/webseeds?hash={h}"),
            format!("/api/v2/torrents/export?hash={h}"),
            "/api/v2/sync/maindata".to_string(),
        ] {
            let (_, _, b) = f.call(Method::GET, &p, "", vec![]).await;
            seen += &String::from_utf8_lossy(&b);
        }
        assert!(!seen.contains("SECRET"), "{seen}");
        // Still the fields the plugin reads.
        let r = &f.get_json("/api/v2/torrents/info").await[0];
        assert_eq!(
            (r["hash"].as_str(), r["state"].as_str()),
            (Some(h.as_str()), Some("stalledUP"))
        );
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn other_torrents_are_invisible() {
        let f = fx(
            json!([
                real_row("a1", "A"),
                real_row("b2", "B"),
                real_row("c3", "C")
            ]),
            &[],
        )
        .await;
        assert_eq!(
            f.get_json("/api/v2/torrents/info?filter=all").await,
            json!([])
        );
        assert_eq!(
            f.get_json("/api/v2/torrents/info?hashes=a1").await,
            json!([])
        );
        assert_eq!(f.get_json("/api/v2/torrents/categories").await, json!({}));
        assert_eq!(f.get_json("/api/v2/torrents/tags").await, json!([]));
        // export is not a virtual read: recorded and answered empty, never forwarded.
        let (s, _, b) = f
            .call(Method::GET, "/api/v2/torrents/export?hash=c3", "", vec![])
            .await;
        assert_eq!((s, b.len()), (StatusCode::OK, 0));
        assert_eq!(f.upstream_calls().await, 0);
    }
}
