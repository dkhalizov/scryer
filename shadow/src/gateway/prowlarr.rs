//! Prowlarr proxy. Scryer's Prowlarr points here with the gateway token as its key (the
//! guard checks and strips it); every call goes through `forward` (GET allowlist, the
//! real key). Torznab answers are rewritten so each Prowlarr URL leads back to the
//! gateway with the gateway token in place of the real key. A
//! `.torrent` fetch is served from the real client when the stack grabbed the same
//! release, fetched from a public indexer otherwise, and refused and recorded
//! (`would_grab`) for an account-bound one. No answer carrying the key ever leaves.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesCData, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer, XmlVersion};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use url::Url;

use super::allowlist::{BODY_LIMIT, Inject, Upstream, forward, indexer_call, strip_credentials};
use super::qbit::QbitState;
use super::record::{Recorded, Recorder, Service};
use super::torrent::{sha1_hex, without_trackers};

/// Which of the stack's torrents is the release behind a Prowlarr download link
/// (implemented by the checker's store, Task 8). `link` is either the release's Torznab
/// guid or the decoded `link` parameter of Prowlarr's `/{id}/download` URL. Prowlarr
/// encrypts that parameter with a fresh IV on every search, so the stack's grab and
/// Scryer's never share it; the guid (as Scryer saw it) is what usually matches, and the
/// gateway asks with the guid first, then the link.
pub trait StackGrabs: Send + Sync {
    fn stack_hash_for_download(&self, indexer_id: u32, link: &str) -> Option<String>;
}

/// The release guid behind each Prowlarr download link the gateway passed on in a
/// search answer, so a later download can be matched to the stack's grab.
pub struct Links {
    conn: Mutex<Connection>,
}

/// A link Scryer has not fetched within three days of the search is forgotten.
// ponytail: one row per link per search (Prowlarr re-encrypts `link` every time), about
// 130k rows a day at a 15-minute RSS cadence over 9 indexers, so tens of MB at this TTL;
// hand Scryer a gateway token per guid instead if `/data` ever runs short.
const LINK_TTL_SECS: i64 = 3 * 24 * 3600;

impl Links {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS links(indexer INTEGER NOT NULL, link_sha1 TEXT NOT NULL,
                guid TEXT NOT NULL, seen_at INTEGER NOT NULL, PRIMARY KEY(indexer, link_sha1));
             CREATE INDEX IF NOT EXISTS links_seen ON links(seen_at);",
        )?;
        Ok(Links {
            conn: Mutex::new(conn),
        })
    }

    pub fn remember(&self, pairs: &[LinkGuid]) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (indexer, link, guid) in pairs {
            tx.execute(
                "INSERT OR REPLACE INTO links(indexer, link_sha1, guid, seen_at) VALUES (?1, ?2, ?3, ?4)",
                params![indexer, sha1_hex(link.as_bytes()), guid, now],
            )?;
        }
        tx.execute(
            "DELETE FROM links WHERE seen_at < ?1",
            [now - LINK_TTL_SECS],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn guid_for(&self, indexer: u32, link: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT guid FROM links WHERE indexer = ?1 AND link_sha1 = ?2",
                params![indexer, sha1_hex(link.as_bytes())],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// Indexer `privacy` by id from Prowlarr's `/api/v1/indexer`, refreshed hourly.
#[derive(Default)]
pub struct PrivacyCache(tokio::sync::Mutex<Option<(Instant, HashMap<u32, String>)>>);

const PRIVACY_TTL: Duration = Duration::from_secs(3600);

pub struct ProwlarrState {
    pub client: Upstream,
    pub base: Url,
    /// `Inject::Prowlarr` with the real key.
    pub inject: Inject,
    pub rec: Arc<Recorder>,
    /// Where Scryer reaches the gateway; rewritten links point at `<gateway_base>/prowlarr`.
    pub gateway_base: Url,
    /// The gateway token, carried by rewritten links as their `apikey` (the real key never).
    pub gateway_token: String,
    pub grabs: Arc<dyn StackGrabs>,
    /// The real qBittorrent (its session and credential) for `torrents/export`.
    pub qbit: Arc<QbitState>,
    pub links: Links,
    pub privacy: PrivacyCache,
}

impl ProwlarrState {
    fn key(&self) -> &str {
        match &self.inject {
            Inject::Prowlarr { api_key } => api_key,
            _ => "",
        }
    }

    fn record(&self, path: &str, method: &str, query: String, note: &str) -> Result<u64> {
        self.rec.record(&Recorded {
            at: chrono::Utc::now(),
            service: Service::Prowlarr,
            method: method.into(),
            path: path.into(),
            query,
            body_sha1: None,
            note: note.into(),
        })
    }
}

/// The router Task 11 mounts at `/prowlarr`; it answers every path itself.
pub fn prowlarr_router(state: Arc<ProwlarrState>) -> Router {
    Router::new().fallback(handle).with_state(state)
}

async fn handle(State(s): State<Arc<ProwlarrState>>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let get = req.method() == Method::GET;
    let res = match indexer_call(&path) {
        Some((id, "download")) if get => download(&s, id, req).await,
        Some((_, "api")) if get => search(&s, req).await,
        // The indexer-call shape with an id the parser rejects (overflow, leading zero):
        // Prowlarr might read it as another indexer than the policy would check.
        None if get && indexer_shape(&path) => s
            .record(&path, "GET", query.clone(), "refused_indexer_id")
            .map(|_| {
                (
                    StatusCode::FORBIDDEN,
                    "not forwarded: non-canonical indexer id",
                )
                    .into_response()
            }),
        // Anything else: `forward` passes allowlisted reads, records and answers the rest.
        _ => Ok(forward(&s.client, &s.base, &s.inject, &s.rec, req).await),
    };
    let res =
        res.unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response());
    keyless(&s, &path, query, res).await
}

/// `/{digits}/api` or `/{digits}/download`, canonical id or not.
fn indexer_shape(path: &str) -> bool {
    matches!(
        path.split('/').collect::<Vec<_>>()[..],
        ["", id, "api" | "download"] if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
    )
}

/// The last door: an answer carrying the real key anywhere (Prowlarr echoing it, or
/// Torznab links built for a host the rewrite does not know, such as Prowlarr's
/// Application URL) is recorded (`apikey_leak`) and replaced by a 502.
async fn keyless(s: &ProwlarrState, path: &str, query: String, res: Response) -> Response {
    let key = s.key();
    if key.is_empty() {
        return res;
    }
    let (parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return (StatusCode::BAD_GATEWAY, "upstream body too large").into_response();
    };
    let leaks = String::from_utf8_lossy(&bytes).contains(key)
        || parts
            .headers
            .values()
            .any(|v| String::from_utf8_lossy(v.as_bytes()).contains(key));
    if !leaks {
        return Response::from_parts(parts, Body::from(bytes));
    }
    match s.record(path, "GET", query, "apikey_leak") {
        Ok(_) => (
            StatusCode::BAD_GATEWAY,
            "upstream answer carried the Prowlarr key; not passed on (recorded)",
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("record: {e}")).into_response(),
    }
}

/// A Torznab call: forwarded, its links rewritten, the link -> guid pairs kept. An
/// answer that does not parse is not passed on (its links could not be rewritten).
async fn search(s: &ProwlarrState, req: Request) -> Result<Response> {
    let res = forward(&s.client, &s.base, &s.inject, &s.rec, req).await;
    let (parts, body) = res.into_parts();
    let bytes = axum::body::to_bytes(body, BODY_LIMIT).await?;
    let rewritten = std::str::from_utf8(&bytes)
        .map_err(anyhow::Error::from)
        .and_then(|xml| rewrite(xml, &s.base, &s.gateway_base, &s.gateway_token));
    let Ok((xml, pairs)) = rewritten else {
        return Ok((
            StatusCode::BAD_GATEWAY,
            "upstream Torznab answer did not parse",
        )
            .into_response());
    };
    s.links.remember(&pairs)?;
    Ok(Response::from_parts(parts, Body::from(xml)))
}

/// A `.torrent` fetch: the stack's own file from the real client when it grabbed this
/// release; else fetched through Prowlarr only from a `public` indexer; else refused.
async fn download(s: &ProwlarrState, id: u32, req: Request) -> Result<Response> {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let link = url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "link")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    let guid = match link.as_str() {
        "" => None,
        l => s.links.guid_for(id, l)?,
    };
    let mut recorded = vec![query];
    if let Some(g) = &guid {
        recorded.push(
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("guid", g)
                .finish(),
        );
    }
    let stack = guid
        .iter()
        .chain(Some(&link).filter(|l| !l.is_empty()))
        .find_map(|k| s.grabs.stack_hash_for_download(id, k));
    if let Some(hash) = stack
        && let Some(bytes) = export(s, &hash).await?
    {
        recorded.push(format!("hash={hash}"));
        s.record(&path, "GET", join(&recorded), "served_from_client")?;
        return Ok(([(header::CONTENT_TYPE, "application/x-bittorrent")], bytes).into_response());
    }
    // Only a literal `public` passes: an unknown indexer or an unreadable list does not.
    if privacy(s, id)
        .await
        .is_some_and(|p| p.eq_ignore_ascii_case("public"))
    {
        s.record(&path, "GET", join(&recorded), "fetched_public")?;
        return Ok(forward(&s.client, &s.base, &s.inject, &s.rec, req).await);
    }
    s.record(&path, "GET", join(&recorded), "would_grab")?;
    Ok((
        StatusCode::FORBIDDEN,
        "not fetched: account-bound indexer (recorded as would_grab)",
    )
        .into_response())
}

fn join(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("&")
}

/// The stack's `.torrent` from the real client (`torrents/export`, a GET through
/// `forward`) without its tracker URLs, which carry private-tracker passkeys; `None`
/// when the client no longer has it, cannot answer or sends no torrent.
async fn export(s: &ProwlarrState, hash: &str) -> Result<Option<Bytes>> {
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("hash", hash)
        .finish();
    let req = Request::get(format!("/api/v2/torrents/export?{q}")).body(Body::empty())?;
    let q = &s.qbit;
    let res = forward(&q.client, &q.base, &q.inject, &q.rec, req).await;
    if !res.status().is_success() {
        return Ok(None);
    }
    let bytes = axum::body::to_bytes(res.into_body(), BODY_LIMIT).await?;
    Ok(without_trackers(&bytes).ok().map(Bytes::from))
}

/// The indexer's `privacy` (`public`, `semiPrivate`, `private`), `None` if unknown.
async fn privacy(s: &ProwlarrState, id: u32) -> Option<String> {
    let mut cache = s.privacy.0.lock().await;
    if cache
        .as_ref()
        .is_none_or(|(at, _)| at.elapsed() >= PRIVACY_TTL)
    {
        // A failed refresh keeps the old table (privacy rarely changes); retried next fetch.
        if let Some(map) = fetch_privacy(s).await {
            *cache = Some((Instant::now(), map));
        }
    }
    cache.as_ref()?.1.get(&id).cloned()
}

async fn fetch_privacy(s: &ProwlarrState) -> Option<HashMap<u32, String>> {
    let req = Request::get("/api/v1/indexer").body(Body::empty()).ok()?;
    let res = forward(&s.client, &s.base, &s.inject, &s.rec, req).await;
    if !res.status().is_success() {
        return None;
    }
    let bytes = axum::body::to_bytes(res.into_body(), BODY_LIMIT)
        .await
        .ok()?;
    let list: Vec<Value> = serde_json::from_slice(&bytes).ok()?;
    Some(
        list.iter()
            .filter_map(|i| {
                let id = u32::try_from(i["id"].as_u64()?).ok()?;
                Some((id, i["privacy"].as_str()?.to_string()))
            })
            .collect(),
    )
}

/// Torznab `xml` with every URL under `prowlarr_base` (in text, CDATA or any attribute,
/// `magneturl` included: Prowlarr proxies magnets through `/{id}/download` too) moved
/// under `<gateway_base>/prowlarr`, without `apikey`. Real `magnet:` values and tracker
/// URLs are left alone.
#[cfg(test)]
pub fn rewrite_torznab(xml: &str, prowlarr_base: &Url, gateway_base: &Url) -> Result<String> {
    Ok(rewrite(xml, prowlarr_base, gateway_base, "")?.0)
}

/// `(indexer, link, guid)`.
type LinkGuid = (u32, String, String);

/// The rewritten document and `(indexer, link, guid)` for every Prowlarr download link
/// inside an `<item>` that has a guid (the guid as rewritten, i.e. as Scryer sees it).
fn rewrite(xml: &str, from: &Url, to: &Url, key: &str) -> Result<(String, Vec<LinkGuid>)> {
    let from = from.as_str().trim_end_matches('/');
    let to = format!("{}/prowlarr", to.as_str().trim_end_matches('/'));
    let mut reader = Reader::from_str(xml);
    let mut w = Writer::new(Vec::new());
    // quick-xml splits character data at every entity (`&amp;`): a URL is only whole
    // once the run is joined, so text is buffered until the next non-text event.
    let mut text = String::new();
    let mut open: Vec<String> = Vec::new();
    let (mut guid, mut found, mut pairs) = (None::<String>, Vec::new(), Vec::new());
    loop {
        let ev = reader.read_event()?;
        match &ev {
            Event::Text(t) => {
                text.push_str(&t.xml10_content());
                continue;
            }
            Event::GeneralRef(r) => {
                match r.resolve_char_ref()? {
                    Some(c) => text.push(c),
                    None => text.push_str(
                        resolve_predefined_entity(r)
                            .with_context(|| format!("unknown entity &{};", &**r))?,
                    ),
                }
                continue;
            }
            _ => {}
        }
        if !text.is_empty() {
            let t = rewrite_urls(&text, from, &to, key, &mut found);
            if open.last().is_some_and(|n| n == "guid") && open.iter().any(|n| n == "item") {
                // Remembered without the gateway token, as the stack's guid reads.
                guid = Some(rewrite_urls(&text, from, &to, "", &mut Vec::new()));
            }
            w.write_event(Event::Text(BytesText::new(&t)))?;
            text.clear();
        }
        match ev {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_string();
                if name == "item" {
                    (guid, found) = (None, Vec::new());
                }
                w.write_event(Event::Start(rewrite_attrs(&e, from, &to, key, &mut found)?))?;
                open.push(name);
            }
            Event::Empty(e) => {
                w.write_event(Event::Empty(rewrite_attrs(&e, from, &to, key, &mut found)?))?
            }
            Event::End(e) => {
                if open.pop().as_deref() == Some("item") {
                    if let Some(g) = guid.take() {
                        pairs.extend(found.drain(..).map(|(i, l)| (i, l, g.clone())));
                    }
                    found.clear();
                }
                w.write_event(Event::End(e))?;
            }
            Event::CData(c) => {
                let t = rewrite_urls(&c.xml10_content(), from, &to, key, &mut found);
                match t.contains("]]>") {
                    true => w.write_event(Event::Text(BytesText::new(&t)))?,
                    false => w.write_event(Event::CData(BytesCData::new(t)))?,
                }
            }
            Event::Eof => break,
            other => w.write_event(other)?,
        }
    }
    Ok((String::from_utf8(w.into_inner())?, pairs))
}

fn rewrite_attrs(
    e: &BytesStart,
    from: &str,
    to: &str,
    key: &str,
    found: &mut Vec<(u32, String)>,
) -> Result<BytesStart<'static>> {
    let mut out = BytesStart::new(e.name().as_ref().to_string());
    for a in e.attributes() {
        let a = a?;
        let v = a.normalized_value(XmlVersion::Implicit1_0)?;
        out.push_attribute((
            a.key.as_ref(),
            rewrite_urls(&v, from, to, key, found).as_str(),
        ));
    }
    Ok(out)
}

/// `s` with every URL under `from` (on a path boundary) moved under `to`, its
/// credentials dropped and `apikey=<key>` (the gateway token) added unless `key` is empty; each Prowlarr download link's `(indexer, link)` goes to `found`.
fn rewrite_urls(
    s: &str,
    from: &str,
    to: &str,
    key: &str,
    found: &mut Vec<(u32, String)>,
) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(from) {
        out.push_str(&rest[..i]);
        let tail = &rest[i + from.len()..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if !(url.is_empty() || url.starts_with(['/', '?', '#'])) {
            // Another host or port that merely starts the same (`:96960`, `/base2`).
            out.push_str(from);
            rest = tail;
            continue;
        }
        let (url, frag) = url
            .split_once('#')
            .map_or((url, None), |(u, f)| (u, Some(f)));
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        if let Some((id, "download")) = indexer_call(path)
            && let Some((_, link)) =
                url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "link")
        {
            found.push((id, link.into_owned()));
        }
        out.push_str(to);
        out.push_str(path);
        let mut query = strip_credentials(query);
        if !key.is_empty() {
            // The gateway token, which the gateway wants on every call: Scryer fetches
            // the link as given.
            let pair = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("apikey", key)
                .finish();
            query = match query.as_str() {
                "" => pair,
                q => format!("{q}&{pair}"),
            };
        }
        if !query.is_empty() {
            out.push('?');
            out.push_str(&query);
        }
        if let Some(f) = frag {
            out.push('#');
            out.push_str(f);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::allowlist::{allowed, upstream_client};
    use crate::gateway::qbit::{AdoptionMap, QbitView};
    use crate::gateway::record::Service;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode};
    use serde_json::json;
    use std::collections::HashMap;
    use tower::ServiceExt;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const KEY: &str = "REALKEY0123456789";
    const GW: &str = "GWTOKEN-prowlarr";

    /// Two releases as Prowlarr serves them: download, enclosure and magnet links
    /// proxied through Prowlarr with its key in a non-first parameter, a tracker guid,
    /// a real magnet, and a URL inside CDATA.
    fn fixture(p: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom" xmlns:torznab="http://torznab.com/schemas/2015/feed">
<channel>
<atom:link href="{p}/12/api?t=search&amp;apikey={KEY}" rel="self" type="application/rss+xml"/>
<title>Prowlarr</title>
<item>
<title>Show.S01E01.1080p &amp; more</title>
<guid>https://tracker.test/details/1</guid>
<comments>https://tracker.test/details/1</comments>
<link>{p}/12/download?link=AAA&amp;apikey={KEY}&amp;file=Show.S01E01</link>
<enclosure url="{p}/12/download?link=AAA&amp;apikey={KEY}&amp;file=Show.S01E01" length="100" type="application/x-bittorrent"/>
<torznab:attr name="magneturl" value="{p}/12/download?link=MMM&amp;file=Show&amp;apikey={KEY}"/>
</item>
<item>
<title>Show.S01E02</title>
<guid>https://tracker.test/details/2</guid>
<link>{p}/12/download?file=Show.S01E02&amp;apikey={KEY}&amp;link=BBB</link>
<enclosure url="{p}/12/download?file=Show.S01E02&amp;apikey={KEY}&amp;link=BBB" length="200" type="application/x-bittorrent"/>
<torznab:attr name="magneturl" value="magnet:?xt=urn:btih:abc&amp;dn=x"/>
<description><![CDATA[mirror {p}/12/download?apikey={KEY}&link=CCC here]]></description>
</item>
</channel>
</rss>"#
        )
    }

    #[test]
    fn torznab_links_point_at_gateway_without_apikey() {
        let p = Url::parse("http://prowlarr.test:9696/base/").unwrap();
        let g = Url::parse("http://gw.test:8080").unwrap();
        let out = rewrite_torznab(&fixture("http://prowlarr.test:9696/base"), &p, &g).unwrap();
        assert!(!out.contains("prowlarr.test"), "{out}");
        assert!(!out.contains("apikey"), "{out}");
        assert!(!out.contains(KEY), "{out}");
        for want in [
            "<link>http://gw.test:8080/prowlarr/12/download?link=AAA&amp;file=Show.S01E01</link>",
            r#"url="http://gw.test:8080/prowlarr/12/download?link=AAA&amp;file=Show.S01E01""#,
            r#"value="http://gw.test:8080/prowlarr/12/download?link=MMM&amp;file=Show""#,
            "<link>http://gw.test:8080/prowlarr/12/download?file=Show.S01E02&amp;link=BBB</link>",
            r#"value="magnet:?xt=urn:btih:abc&amp;dn=x""#,
            "<![CDATA[mirror http://gw.test:8080/prowlarr/12/download?link=CCC here]]>",
            "<title>Show.S01E01.1080p &amp; more</title>",
            "<guid>https://tracker.test/details/1</guid>",
        ] {
            assert!(out.contains(want), "missing {want}\n{out}");
        }
        let (_, pairs) = rewrite(&fixture("http://prowlarr.test:9696/base"), &p, &g, "").unwrap();
        let g1 = "https://tracker.test/details/1".to_string();
        let g2 = "https://tracker.test/details/2".to_string();
        assert_eq!(
            pairs,
            [
                (12, "AAA".into(), g1.clone()),
                (12, "AAA".into(), g1.clone()),
                (12, "MMM".into(), g1),
                (12, "BBB".into(), g2.clone()),
                (12, "BBB".into(), g2.clone()),
                (12, "CCC".into(), g2),
            ]
        );
        assert!(rewrite_torznab("<rss><item></rss>", &p, &g).is_err());
    }

    /// A guid that is itself a Prowlarr link is shown to Scryer with the gateway token
    /// (Scryer may fetch it) but remembered without it, as the stack's guid would read.
    #[test]
    fn a_prowlarr_link_guid_is_remembered_without_the_token() {
        let p = Url::parse("http://prowlarr.test:9696/").unwrap();
        let g = Url::parse("http://gw.test:8080").unwrap();
        let xml = format!(
            "<rss><channel><item><guid>http://prowlarr.test:9696/12/download?link=AAA&amp;apikey={KEY}</guid>\
             <link>http://prowlarr.test:9696/12/download?link=AAA&amp;apikey={KEY}</link></item></channel></rss>"
        );
        let (out, pairs) = rewrite(&xml, &p, &g, "GWTOKEN-x").unwrap();
        assert!(out.contains("apikey=GWTOKEN-x"), "{out}");
        let guid = "http://gw.test:8080/prowlarr/12/download?link=AAA".to_string();
        assert_eq!(
            pairs,
            [(12, "AAA".into(), guid.clone()), (12, "AAA".into(), guid)]
        );
    }

    struct Grabs(HashMap<(u32, String), String>);
    impl StackGrabs for Grabs {
        fn stack_hash_for_download(&self, indexer_id: u32, link: &str) -> Option<String> {
            self.0.get(&(indexer_id, link.to_string())).cloned()
        }
    }
    struct NoAdopt;
    impl AdoptionMap for NoAdopt {
        fn stack_hash_for(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct Fx {
        prowlarr: MockServer,
        qbit: MockServer,
        app: Router,
        rec: Arc<Recorder>,
        _dir: tempfile::TempDir,
    }

    /// The gateway at `/prowlarr` in front of a fake Prowlarr (indexer 12 public, 7
    /// semi-private, 8 private) and a fake real qBittorrent that exports `stackhash`.
    async fn fx(grabs: &[(u32, &str, &str)]) -> Fx {
        let prowlarr = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/indexer"))
            .and(header("x-api-key", KEY))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 12, "name": "Public A", "privacy": "public"},
                {"id": 7, "name": "Bound B", "privacy": "semiPrivate"},
                {"id": 8, "name": "Bound C", "privacy": "private"},
            ])))
            .mount(&prowlarr)
            .await;
        let qbit = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=gw")
                    .set_body_string("Ok."),
            )
            .mount(&qbit)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/torrents/export"))
            .and(query_param("hash", "stackhash"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(b"d4:infod4:name1:xee".to_vec(), "application/x-bittorrent"),
            )
            .mount(&qbit)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/torrents/export"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&qbit)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::open(&dir.path().join("rec.db")).unwrap());
        let qstate = QbitState {
            client: upstream_client(),
            base: Url::parse(&qbit.uri()).unwrap(),
            inject: Inject::qbit("u", "p"),
            rec: rec.clone(),
            view: QbitView::open(&dir.path().join("qbit.db")).unwrap(),
            adopt: Arc::new(NoAdopt),
            real_downloads: "/downloads".into(),
            shadow_downloads: "/shadow/torrent/downloads".into(),
        };
        let state = ProwlarrState {
            client: upstream_client(),
            base: Url::parse(&prowlarr.uri()).unwrap(),
            inject: Inject::Prowlarr {
                api_key: KEY.into(),
            },
            rec: rec.clone(),
            gateway_base: Url::parse("http://gw.test:8080").unwrap(),
            gateway_token: GW.into(),
            grabs: Arc::new(Grabs(
                grabs
                    .iter()
                    .map(|(i, l, h)| ((*i, l.to_string()), h.to_string()))
                    .collect(),
            )),
            qbit: Arc::new(qstate),
            links: Links::open(&dir.path().join("links.db")).unwrap(),
            privacy: Default::default(),
        };
        let app = Router::new().nest("/prowlarr", prowlarr_router(Arc::new(state)));
        Fx {
            prowlarr,
            qbit,
            app,
            rec,
            _dir: dir,
        }
    }

    impl Fx {
        async fn call(&self, m: Method, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let req = Request::builder()
                .method(m)
                .uri(format!("/prowlarr{uri}"))
                .header("x-api-key", "dummy")
                .body(Body::empty())
                .unwrap();
            let res = self.app.clone().oneshot(req).await.unwrap();
            let (parts, body) = res.into_parts();
            (
                parts.status,
                parts.headers,
                to_bytes(body, 64 << 20).await.unwrap().to_vec(),
            )
        }
        fn notes(&self) -> Vec<(String, String, String)> {
            self.rec
                .after(0, 100)
                .unwrap()
                .into_iter()
                .filter(|(_, r)| r.service == Service::Prowlarr)
                .map(|(_, r)| (r.path, r.note, r.query))
                .collect()
        }
        /// Prowlarr saw allowlisted GETs only, each with the real key and never the
        /// caller's; the real qBittorrent saw reads and the gateway's login only.
        async fn assert_only_reads(&self) {
            for r in self.prowlarr.received_requests().await.unwrap() {
                assert_eq!(r.method.as_str(), "GET", "{}", r.url);
                assert!(
                    allowed(Service::Prowlarr, &Method::GET, r.url.path()),
                    "{}",
                    r.url
                );
                assert_eq!(r.headers["x-api-key"], KEY);
                assert!(!r.url.as_str().contains("apikey"), "{}", r.url);
            }
            for r in self.qbit.received_requests().await.unwrap() {
                let (m, p) = (r.method.as_str(), r.url.path());
                assert!(
                    (m == "GET" && allowed(Service::Qbit, &Method::GET, p))
                        || (m == "POST" && p == "/api/v2/auth/login"),
                    "{m} {p} reached the real client"
                );
            }
        }
    }

    fn no_download(at: &str) -> Mock {
        Mock::given(method("GET"))
            .and(path(at.to_string()))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
    }

    #[tokio::test]
    async fn search_is_rewritten_and_never_returns_the_key() {
        let f = fx(&[]).await;
        Mock::given(method("GET"))
            .and(path("/12/api"))
            .and(query_param("t", "search"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(fixture(&f.prowlarr.uri()), "application/rss+xml"),
            )
            .expect(1)
            .mount(&f.prowlarr)
            .await;
        let (s, h, b) = f
            .call(Method::GET, "/12/api?t=search&q=show&apikey=dummy")
            .await;
        let body = String::from_utf8(b).unwrap();
        assert_eq!(s, StatusCode::OK, "{body}");
        assert_eq!(h["content-type"], "application/rss+xml");
        assert!(!body.contains(KEY), "{body}");
        assert!(!body.contains(&f.prowlarr.uri()), "{body}");
        // Scryer fetches the link as given: it carries the gateway token, never the real key.
        assert!(
            body.contains(&format!("http://gw.test:8080/prowlarr/12/download?link=AAA&amp;file=Show.S01E01&amp;apikey={GW}"))
                || body.contains(&format!("http://gw.test:8080/prowlarr/12/download?link=AAA&file=Show.S01E01&apikey={GW}")),
            "{body}"
        );
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn download_matching_stack_grab_served_from_client() {
        // Prowlarr encrypts `link` with a fresh IV on every search, so the stack's grab
        // is found by the release guid the gateway saw next to the link.
        let f = fx(&[(7, "https://tracker.test/details/1", "stackhash")]).await;
        f.prowlarr.register(no_download("/7/download")).await;
        Mock::given(method("GET"))
            .and(path("/7/api"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                fixture(&f.prowlarr.uri()).replace("/12/", "/7/"),
                "application/rss+xml",
            ))
            .mount(&f.prowlarr)
            .await;
        assert_eq!(
            f.call(Method::GET, "/7/api?t=search&q=show").await.0,
            StatusCode::OK
        );
        let (s, h, b) = f
            .call(
                Method::GET,
                "/7/download?link=AAA&file=Show.S01E01&apikey=dummy",
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        assert_eq!(b, b"d4:infod4:name1:xee");
        assert_eq!(h["content-type"], "application/x-bittorrent");
        let notes = f.notes();
        let last = notes.last().unwrap();
        assert_eq!(
            (last.0.as_str(), last.1.as_str()),
            ("/7/download", "served_from_client")
        );
        assert!(
            last.2.contains("link=AAA") && last.2.contains("hash=stackhash"),
            "{}",
            last.2
        );
        f.assert_only_reads().await;
    }

    /// The stack's own `.torrent` from a private tracker carries the passkey in its
    /// announce URLs: served without them, the `info` dict byte-identical (same hash).
    #[tokio::test]
    async fn exported_torrent_is_served_without_tracker_urls() {
        let f = fx(&[(8, "https://tracker.test/details/2", "passhash")]).await;
        let info = "d6:lengthi7e4:name1:x12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAA7:privatei1ee";
        let ann = "http://bt.tracker.test/ann?passkey=SECRET";
        let real = format!(
            "d8:announce{}:{ann}13:announce-listll{}:{ann}ee7:comment{}:{ann}10:created by2:qb13:creation datei5e9:httpseedsl{}:{ann}e4:info{info}8:url-listl{}:{ann}ee",
            ann.len(),
            ann.len(),
            ann.len(),
            ann.len(),
            ann.len()
        );
        Mock::given(method("GET"))
            .and(path("/api/v2/torrents/export"))
            .and(query_param("hash", "passhash"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(real.clone(), "application/x-bittorrent"),
            )
            .with_priority(1)
            .mount(&f.qbit)
            .await;
        let (s, _, b) = f
            .call(
                Method::GET,
                "/8/download?link=https%3A%2F%2Ftracker.test%2Fdetails%2F2",
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let served = String::from_utf8_lossy(&b);
        assert!(
            !served.contains("SECRET") && !served.contains("tracker.test"),
            "{served}"
        );
        assert!(served.contains(&format!("4:info{info}")), "{served}");
        use crate::gateway::torrent::info_hash;
        assert_eq!(info_hash(&b).unwrap(), info_hash(real.as_bytes()).unwrap());
        assert_eq!(f.notes().last().unwrap().1, "served_from_client");
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn download_matching_by_link_and_export_gone_falls_back_to_policy() {
        // The stack's torrent is gone from the client (export 404): the indexer policy
        // decides, here account-bound, so nothing is fetched.
        let f = fx(&[(8, "LLL", "gonehash")]).await;
        f.prowlarr.register(no_download("/8/download")).await;
        let (s, _, _) = f.call(Method::GET, "/8/download?link=LLL&file=X").await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert_eq!(f.notes().last().unwrap().1, "would_grab");
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn download_public_is_forwarded() {
        let f = fx(&[]).await;
        Mock::given(method("GET"))
            .and(path("/12/download"))
            .and(query_param("link", "BBB"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(b"d4:infod4:name1:yee".to_vec(), "application/x-bittorrent"),
            )
            .expect(1)
            .mount(&f.prowlarr)
            .await;
        let (s, _, b) = f
            .call(
                Method::GET,
                "/12/download?link=BBB&file=Show.S01E02&apikey=dummy",
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, b"d4:infod4:name1:yee");
        let last = f.notes().pop().unwrap();
        assert_eq!(
            (last.0.as_str(), last.1.as_str()),
            ("/12/download", "fetched_public")
        );
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn download_account_bound_is_refused_and_recorded() {
        let f = fx(&[]).await;
        for p in ["/7/download", "/8/download", "/99/download"] {
            f.prowlarr.register(no_download(p)).await;
        }
        for (id, file) in [(7u64, "Semi"), (8, "Private"), (99, "Unknown")] {
            let (s, _, _) = f
                .call(
                    Method::GET,
                    &format!("/{id}/download?link=L{id}&file={file}"),
                )
                .await;
            assert_eq!(s, StatusCode::FORBIDDEN, "indexer {id}");
        }
        let notes = f.notes();
        assert_eq!(notes.len(), 3, "{notes:?}");
        for ((p, note, q), id) in notes.iter().zip([7, 8, 99]) {
            assert_eq!(
                (p.as_str(), note.as_str()),
                (format!("/{id}/download").as_str(), "would_grab")
            );
            assert!(
                q.contains(&format!("link=L{id}")) && q.contains("file="),
                "{q}"
            );
        }
        f.assert_only_reads().await;
    }

    /// An indexer id the canonical parser rejects (over `u32::MAX`, a leading zero) could
    /// name another indexer upstream than the one the policy checked: refused 403 and
    /// recorded, for searches and downloads alike, never forwarded.
    #[tokio::test]
    async fn non_canonical_indexer_id_is_refused_never_forwarded() {
        let f = fx(&[]).await;
        Mock::given(wiremock::matchers::path_regex("^/[0-9]+/(api|download)$"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .named("indexer call upstream")
            .mount(&f.prowlarr)
            .await;
        let paths = [
            "/4294967296/api",
            "/4294967296/download",
            "/012/download",
            "/0012/api",
            "/0/api",
        ];
        for p in paths {
            let (s, _, _) = f.call(Method::GET, &format!("{p}?t=search&link=L")).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{p}");
            assert!(!allowed(Service::Prowlarr, &Method::GET, p), "{p}");
        }
        let notes = f.notes();
        assert_eq!(notes.len(), paths.len(), "{notes:?}");
        for ((p, note, _), want) in notes.iter().zip(paths) {
            assert_eq!((p.as_str(), note.as_str()), (want, "refused_indexer_id"));
        }
        assert!(allowed(Service::Prowlarr, &Method::GET, "/12/api"));
        assert!(allowed(
            Service::Prowlarr,
            &Method::GET,
            "/4294967295/download"
        ));
    }

    #[tokio::test]
    async fn non_get_never_forwarded() {
        let f = fx(&[]).await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&f.prowlarr)
            .await;
        for (m, p) in [
            (Method::POST, "/12/api?t=search"),
            (Method::POST, "/12/download?link=x"),
            (Method::DELETE, "/api/v1/indexer/3"),
            (Method::PUT, "/api/v1/indexer/3"),
            (Method::POST, "/api/v1/command"),
        ] {
            assert_eq!(f.call(m.clone(), p).await.0, StatusCode::OK, "{m} {p}");
        }
        let notes = f.notes();
        assert_eq!(notes.len(), 5);
        assert!(notes.iter().all(|(_, n, _)| n == "refused"), "{notes:?}");
    }

    #[tokio::test]
    async fn a_body_carrying_the_key_is_never_returned() {
        let f = fx(&[]).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/system/status"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"apiKey": KEY})))
            .mount(&f.prowlarr)
            .await;
        // A Torznab body Prowlarr built for another host (its Application URL) is not
        // rewritten, and must not reach Scryer either.
        Mock::given(method("GET"))
            .and(path("/12/api"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                fixture("https://prowlarr.elsewhere.test"),
                "application/rss+xml",
            ))
            .mount(&f.prowlarr)
            .await;
        // A credential field is masked (and the guard drops any other answer carrying
        // the key); a foreign Torznab body is refused here.
        let (s, _, b) = f.call(Method::GET, "/api/v1/system/status").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(String::from_utf8_lossy(&b), r#"{"apiKey":"********"}"#);
        let (s, _, b) = f.call(Method::GET, "/12/api?t=search").await;
        assert_eq!(s, StatusCode::BAD_GATEWAY);
        assert!(!String::from_utf8_lossy(&b).contains(KEY));
        let notes = f.notes();
        assert!(
            notes.iter().all(|(_, n, _)| n == "apikey_leak"),
            "{notes:?}"
        );
        assert_eq!(notes.len(), 1);
    }
}
