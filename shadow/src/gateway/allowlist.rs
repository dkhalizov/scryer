//! The only door to the real services: `allowed` (the GET allowlist) and `forward`,
//! which re-checks it, records and answers locally whatever it refuses, sends GET only
//! and injects the gateway's own credential.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use url::Url;

use super::record::{Recorded, Recorder, Service};

/// What Scryer's qBittorrent plugin reads (`app/version`, `app/preferences`,
/// `torrents/info`), plus `torrents/export`, which only the gateway itself fetches.
const QBIT_READS: &[&str] = &[
    "/api/v2/app/version",
    "/api/v2/app/preferences",
    "/api/v2/torrents/info",
    "/api/v2/torrents/export",
];
/// qBittorrent also takes these reads as a POST form; `forward` sends them upstream as GET.
const QBIT_POST_READS: &[&str] = &["/api/v2/torrents/info", "/api/v2/torrents/export"];
const PROWLARR_READS: &[&str] = &[
    "/api/v1/indexer",
    "/api/v1/system/status",
    "/api/v1/appprofile",
];
/// The reads Scryer's SourceImport makes of Sonarr/Radarr (`external_import.rs`), plus
/// `downloadclient/{id}`. Everything else, searches (`release`) included, is refused.
const ARR_IMPORT_READS: &[&str] = &[
    "/api",
    "/api/v3/system/status",
    "/api/v3/rootfolder",
    "/api/v3/downloadclient",
    "/api/v3/indexer",
    "/api/v3/config/naming",
    "/api/v3/config/mediamanagement",
    "/api/v3/metadata",
    "/api/v3/qualityprofile",
    "/api/v3/series",
    "/api/v3/episode",
    "/api/v3/movie",
    ARR_HISTORY,
];
/// Release names of imported files (P122, P129). `forward` passes imports only: a grab
/// event carries tracker links.
const ARR_HISTORY: &str = "/api/v3/history";

/// Whether a history query asks for `DownloadFolderImported` (3) events and no others.
/// The arrs take `eventType` more than once and in any case; an encoded query could hide one.
fn imports_only(query: &str) -> bool {
    let mut kinds = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| key.eq_ignore_ascii_case("eventType"))
        .peekable();
    !query.contains(['%', '+']) && kinds.peek().is_some() && kinds.all(|(_, kind)| kind == "3")
}
/// The one read Scryer's importSeerrRequests makes (`seerr_import.rs`, P89).
const SEERR_READS: &[&str] = &["/api/v1/request"];
/// Query parameters and headers that carry a credential; never stored, never relayed.
const CREDENTIALS: &[&str] = &["apikey", "x-api-key", "x-plex-token"];

/// Whether a call may reach the real service. Only reads pass, and only on a canonical
/// path: anything the upstream URL parser or server could rewrite (`.`/`..` segments,
/// `//`, `\`, percent escapes) is refused, so the check is on the path that is sent.
pub fn allowed(service: Service, method: &Method, path: &str) -> bool {
    // ponytail: '%' is refused outright; decode and re-check if a needed read ever has one.
    let canonical = path.starts_with('/')
        && !path.contains(['%', '\\'])
        && !path.contains("//")
        && path.split('/').all(|seg| seg != "." && seg != "..");
    if !canonical {
        return false;
    }
    match service {
        Service::Qbit => {
            (*method == Method::GET && QBIT_READS.contains(&path))
                || (*method == Method::POST && QBIT_POST_READS.contains(&path))
        }
        Service::Prowlarr => {
            *method == Method::GET
                && (PROWLARR_READS.contains(&path) || indexer_call(path).is_some())
        }
        Service::Plex => *method == Method::GET && plex_read(path),
        // The proxy checks the host; this is the union of its reads.
        Service::PlexTv => {
            *method == Method::GET
                && (path == PLEX_WATCHLIST
                    || path == PLEX_ACCOUNT
                    || path == PLEX_RESOURCES
                    || plex_rss_feed(path))
        }
        Service::Egress => false,
        Service::Seerr => *method == Method::GET && SEERR_READS.contains(&path),
        Service::Sonarr | Service::Radarr => {
            *method == Method::GET
                && (ARR_IMPORT_READS.contains(&path)
                    || path
                        .strip_prefix("/api/v3/downloadclient/")
                        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())))
        }
    }
}

/// `/{id}/api` or `/{id}/download` (Prowlarr's per-indexer Torznab and download) with
/// a canonical id: no leading zero, `1..=u32::MAX`. The one parser `allowed` and the
/// Prowlarr proxy share, so the policy checks the indexer the upstream will see.
pub fn indexer_call(path: &str) -> Option<(u32, &str)> {
    match path.split('/').collect::<Vec<_>>()[..] {
        ["", id, kind @ ("api" | "download")]
            if id.bytes().all(|b| b.is_ascii_digit()) && !id.starts_with('0') =>
        {
            Some((id.parse().ok()?, kind))
        }
        _ => None,
    }
}

/// The Plex server reads Scryer makes: media server signals, the playback probe, the
/// catalog scan and the notification plugin (its refresh is recorded before `forward`).
fn plex_read(p: &str) -> bool {
    let id = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match p.split('/').skip(1).collect::<Vec<_>>()[..] {
        ["identity"] | ["library", "sections"] | ["status", "sessions"] => true,
        ["status", "sessions", "history", "all"] => true,
        ["library", "sections", key, "all" | "recentlyAdded"] => id(key),
        ["library", "metadata", ids] => ids.split(',').all(id),
        ["library", "metadata", key, "allLeaves"] => id(key),
        _ => false,
    }
}

/// The Plex list plugin's watchlist read (discover.provider.plex.tv).
pub const PLEX_WATCHLIST: &str = "/library/sections/watchlist/all";
/// The account read (plex.tv) the list plugin and media server signals make.
pub const PLEX_ACCOUNT: &str = "/users/account.json";
/// The server list (plex.tv) Scryer's Plex account link check reads; masked as XML.
pub const PLEX_RESOURCES: &str = "/api/resources";

/// `/<feed id>` on rss.plex.tv, as the list plugin's pattern takes it.
pub fn plex_rss_feed(p: &str) -> bool {
    p.strip_prefix('/').is_some_and(|id| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// `query` without credential parameters (`apikey`, `X-Plex-Token`, any case); every
/// other pair is kept byte for byte.
pub fn strip_credentials(query: &str) -> String {
    query
        .split('&')
        .filter(|pair| {
            let key = url::form_urlencoded::parse(pair.as_bytes())
                .next()
                .map(|(k, _)| k.to_ascii_lowercase());
            !pair.is_empty() && !key.is_some_and(|k| CREDENTIALS.contains(&k.as_str()))
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// The gateway's own credential for one upstream service; also names the service.
pub enum Inject {
    /// Cookie session the gateway logs in for itself (POST `auth/login`, the one non-GET
    /// upstream call); whatever cookie comes back is replayed.
    Qbit {
        user: String,
        pass: String,
        session: tokio::sync::Mutex<QbitSession>,
    },
    Prowlarr {
        api_key: String,
    },
    Plex {
        token: String,
    },
    /// plex.tv hosts through the egress proxy; an empty token (the RSS feed) sends none.
    PlexTv {
        token: String,
    },
    /// Sonarr/Radarr for SourceImport, Seerr for its request import: `X-Api-Key`, like
    /// Prowlarr.
    Arr {
        service: Service,
        api_key: String,
    },
}

impl Inject {
    pub fn qbit(user: impl Into<String>, pass: impl Into<String>) -> Self {
        Inject::Qbit {
            user: user.into(),
            pass: pass.into(),
            session: Default::default(),
        }
    }

    /// The real credentials this inject holds: never passed on in an answer.
    pub fn service(&self) -> Service {
        match self {
            Inject::Qbit { .. } => Service::Qbit,
            Inject::Prowlarr { .. } => Service::Prowlarr,
            Inject::Plex { .. } => Service::Plex,
            Inject::PlexTv { .. } => Service::PlexTv,
            Inject::Arr { service, .. } => *service,
        }
    }
}

/// The gateway's qBittorrent login state. qBittorrent counts failed logins per client IP
/// until one succeeds and bans the IP at 5 (default, for an hour), so a refusal is not
/// retried on every call: a wrong password (`Fails.`, 401 from 5.2) never again
/// (credentials change only on restart), any other refusal (a 403 while banned) not
/// before `LOGIN_BACKOFF`.
#[derive(Default)]
pub enum QbitSession {
    #[default]
    None,
    Cookie(String),
    WrongPassword,
    /// Refused; no new login before this instant.
    Refused(std::time::Instant),
}

const LOGIN_BACKOFF: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// The only client `forward` takes. Redirects are not followed: reqwest would carry the
/// injected `X-Api-Key`/`X-Plex-Token` to wherever a redirect points (a tracker, or a
/// path `allowed` never saw); the caller gets the 3xx instead. The field is private, so
/// `upstream_client()` is the only way to make one.
#[derive(Clone)]
pub struct Upstream(reqwest::Client);

pub fn upstream_client() -> Upstream {
    Upstream(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("reqwest client"),
    )
}

const FORM_LIMIT: usize = 64 << 10;
// ponytail: whole bodies in memory; fine for API JSON, Torznab XML and .torrent files.
pub(crate) const BODY_LIMIT: usize = 64 << 20;

/// Sends an allowlisted call to the real service as a GET with the gateway's credential.
/// A call `allowed` refuses never leaves: it is recorded (note `refused`) and answered
/// `200` empty, like any write (`500` if it cannot be recorded). Upstream failure:
/// `502`. The caller's credentials, cookies and browser headers are dropped; upstream
/// `Set-Cookie` is not relayed.
pub async fn forward(
    client: &Upstream,
    base: &Url,
    inject: &Inject,
    rec: &Recorder,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path();
    if !allowed(inject.service(), &parts.method, path)
        || (path == ARR_HISTORY && !imports_only(parts.uri.query().unwrap_or("")))
    {
        let refused = Recorded {
            at: chrono::Utc::now(),
            service: inject.service(),
            method: parts.method.to_string(),
            path: path.to_string(),
            query: parts.uri.query().unwrap_or("").to_string(),
            body_sha1: None,
            note: "refused".into(),
        };
        return match rec.record(&refused) {
            Ok(_) => StatusCode::OK.into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("record: {e}")).into_response(),
        };
    }
    let mut query = parts.uri.query().unwrap_or("").to_string();
    if parts.method == Method::POST {
        // A POST read (qBittorrent form): its fields become the GET query.
        let Ok(form) = axum::body::to_bytes(body, FORM_LIMIT).await else {
            return (StatusCode::PAYLOAD_TOO_LARGE, "form too large").into_response();
        };
        let form = String::from_utf8_lossy(&form);
        if !form.is_empty() {
            query = [query.as_str(), form.trim()]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("&");
        }
    }
    let query = strip_credentials(&query);
    // Concatenate rather than `Url::join`, which would drop a base path prefix.
    let mut url = format!("{}{}", base.as_str().trim_end_matches('/'), path);
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    let mut headers = relayed_headers(&parts.headers);
    let json = json_only(inject.service(), path);
    if json {
        headers.insert(
            axum::http::header::ACCEPT,
            axum::http::HeaderValue::from_static("application/json"),
        );
    }
    let xml = inject.service() == Service::PlexTv && path == PLEX_RESOURCES;
    if xml {
        headers.insert(
            axum::http::header::ACCEPT,
            axum::http::HeaderValue::from_static("application/xml"),
        );
    }

    let send = |cookie: Option<String>| {
        let mut rb = client.0.get(&url).headers(headers.clone());
        match inject {
            Inject::Prowlarr { api_key } | Inject::Arr { api_key, .. } => {
                rb = rb.header("x-api-key", api_key)
            }
            Inject::Plex { token } => rb = rb.header("x-plex-token", token),
            // The public RSS feed is never sent a token.
            Inject::PlexTv { token } if !token.is_empty() => rb = rb.header("x-plex-token", token),
            Inject::PlexTv { .. } => {}
            Inject::Qbit { .. } => {
                // qBittorrent's CSRF check wants Origin/Referer, if sent, to match its host.
                let origin = base.origin().ascii_serialization();
                rb = rb.header("referer", &origin).header("origin", &origin);
                if let Some(c) = cookie.filter(|c| !c.is_empty()) {
                    rb = rb.header("cookie", c);
                }
            }
        }
        rb.send()
    };

    let res = match inject {
        Inject::Qbit { .. } => {
            let cookie = match qbit_cookie(client, base, inject, None).await {
                Ok(c) => c,
                Err(e) => return bad_gateway(e),
            };
            match send(Some(cookie.clone())).await {
                // Session expired: log in again, once.
                Ok(r) if r.status() == reqwest::StatusCode::FORBIDDEN => {
                    match qbit_cookie(client, base, inject, Some(&cookie)).await {
                        Ok(c) => send(Some(c)).await,
                        Err(e) => return bad_gateway(e),
                    }
                }
                other => other,
            }
        }
        _ => send(None).await,
    };
    let res = match res {
        Ok(r) => r,
        Err(e) => return bad_gateway(e),
    };
    let status = res.status();
    // A slice of a credential-bearing answer would slip past the masking and leak check.
    if status == reqwest::StatusCode::PARTIAL_CONTENT {
        return bad_gateway("partial answer refused");
    }
    let mut out_headers = HeaderMap::new();
    for (k, v) in res.headers() {
        if !matches!(
            k.as_str(),
            "connection"
                | "keep-alive"
                | "transfer-encoding"
                | "te"
                | "trailer"
                | "upgrade"
                | "content-length"
                | "set-cookie"
        ) && !k.as_str().starts_with("proxy-")
        {
            out_headers.append(k, v.clone());
        }
    }
    if res.content_length().is_some_and(|n| n > BODY_LIMIT as u64) {
        return bad_gateway("upstream body too large");
    }
    let bytes = match res.bytes().await {
        Ok(b) if json && serde_json::from_slice::<serde_json::Value>(&b).is_err() => {
            return bad_gateway("answer is not JSON, so it cannot be masked; not passed on");
        }
        Ok(b) if inject.service() == Service::Seerr => {
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
            serde_json::to_vec(&seerr_request_list(&v))
                .unwrap_or_default()
                .into()
        }
        Ok(b) if xml => match mask_xml(&b) {
            Ok(m) => m.into(),
            Err(e) => {
                return bad_gateway(format!(
                    "answer is not XML ({e}), so it cannot be masked; not passed on"
                ));
            }
        },
        Ok(b) => redact_body(b),
        Err(e) => return bad_gateway(e),
    };
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    *resp.headers_mut() = out_headers;
    resp
}

/// What masks a credential in a proxied answer: the arrs' own mask, which Scryer's
/// import already reads as "not returned".
const MASK: &str = "********";

fn secret_name(n: &str) -> bool {
    let n = n.to_ascii_lowercase();
    [
        "password", "passwd", "cookie", "apikey", "api_key", "passkey", "token", "secret",
    ]
    .iter()
    .any(|w| n.contains(w))
}

/// A JSON answer with every credential masked: a value under a credential-like key, and
/// the `value` of an arr/Prowlarr field definition whose name is credential-like or whose
/// `privacy` is `password` or `apiKey`. Anything that is not JSON passes unchanged.
/// Reads whose answers can carry credentials and are masked as JSON: asked for as JSON,
/// and dropped (502) when they are not.
fn json_only(service: Service, path: &str) -> bool {
    match service {
        Service::Sonarr | Service::Radarr => true,
        Service::Prowlarr => path.starts_with("/api/v1/"),
        Service::Qbit => path == "/api/v2/app/preferences",
        Service::PlexTv => path == PLEX_ACCOUNT,
        Service::Seerr => true,
        Service::Plex | Service::Egress => false,
    }
}

fn redact_body(b: axum::body::Bytes) -> axum::body::Bytes {
    match serde_json::from_slice::<serde_json::Value>(&b) {
        Ok(mut v) => {
            redact(&mut v);
            serde_json::to_vec(&v).map_or(b, Into::into)
        }
        Err(_) => b,
    }
}

fn redact(v: &mut serde_json::Value) {
    use serde_json::Value;
    let mask = |x: &mut Value| {
        if !matches!(x, Value::Null | Value::Bool(_) | Value::Number(_)) && x.as_str() != Some("") {
            *x = Value::String(MASK.into());
        }
    };
    match v {
        Value::Object(m) => {
            let field = m
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(secret_name)
                || m.get("privacy")
                    .and_then(Value::as_str)
                    .is_some_and(|p| matches!(p, "password" | "apiKey"));
            for (k, x) in m.iter_mut() {
                if secret_name(k) || (field && k == "value") {
                    mask(x);
                } else {
                    redact(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(redact),
        _ => {}
    }
}

/// Seerr's request list cut to the fields Scryer's import reads (`seerr_import.rs`), the
/// way `mask_xml` drops what it does not need: Seerr's user objects carry the email and,
/// on some Overseerr/Jellyseerr versions, Plex/Jellyfin tokens and notification settings
/// whose key names no mask could know. A `message` (an error answer) is kept.
fn seerr_request_list(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    let pick = |v: &Value, keys: &[&str]| -> Value {
        keys.iter()
            .filter_map(|k| Some((k.to_string(), v.get(*k)?.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    let request = |r: &Value| {
        let mut out = pick(r, &["id", "status", "type", "createdAt", "updatedAt"]);
        out["media"] = pick(&r["media"], &["mediaType", "tmdbId", "tvdbId"]);
        out["requestedBy"] = match &r["requestedBy"] {
            Value::Null => Value::Null,
            u => pick(
                u,
                &[
                    "id",
                    "plexId",
                    "jellyfinUserId",
                    "plexUsername",
                    "jellyfinUsername",
                ],
            ),
        };
        out
    };
    let mut out = pick(v, &["message"]);
    out["pageInfo"] = pick(&v["pageInfo"], &["page", "pages", "pageSize", "results"]);
    out["results"] = v["results"]
        .as_array()
        .map(|rs| rs.iter().map(request).collect())
        .unwrap_or_default();
    out
}

/// An XML answer kept to its elements with every credential-like attribute masked
/// (plex.tv `api/resources`: each server's `accessToken`, the owner's server carrying the
/// account token itself). Text, comments and the like are dropped, not relayed: no
/// token can ride in them. Err when it is not XML with a root element.
// ponytail: attributes only; mask element text too if an XML read ever carries a secret there.
fn mask_xml(b: &[u8]) -> anyhow::Result<Vec<u8>> {
    use quick_xml::events::{BytesStart, Event};
    let masked = |e: &BytesStart| -> anyhow::Result<BytesStart<'static>> {
        let mut out = e.to_owned();
        out.clear_attributes();
        for a in e.attributes() {
            let a = a?;
            let key: &str = a.key.as_ref();
            if secret_name(key) {
                out.push_attribute((key, MASK));
            } else {
                out.push_attribute(a);
            }
        }
        Ok(out)
    };
    let mut r = quick_xml::Reader::from_reader(b);
    let mut w = quick_xml::Writer::new(Vec::new());
    let (mut buf, mut root) = (Vec::new(), false);
    loop {
        match r.read_event_into(&mut buf)? {
            Event::Start(e) => {
                root = true;
                w.write_event(Event::Start(masked(&e)?))?;
            }
            Event::Empty(e) => {
                root = true;
                w.write_event(Event::Empty(masked(&e)?))?;
            }
            e @ (Event::End(_) | Event::Decl(_)) => w.write_event(e)?,
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    anyhow::ensure!(root, "no root element");
    Ok(w.into_inner())
}

/// Caller headers worth relaying: content negotiation, caching, and Plex client
/// identification. Everything else (cookies, credentials, Origin/Referer, Host,
/// method overrides, Accept-Encoding) is dropped.
fn relayed_headers(h: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (k, v) in h {
        let n = k.as_str();
        // No range or conditional header: every answer is masked and leak-checked whole.
        let keep = matches!(n, "accept" | "accept-language" | "user-agent")
            || (n.starts_with("x-plex-") && n != "x-plex-token");
        if keep {
            out.append(k, v.clone());
        }
    }
    out
}

fn bad_gateway(e: impl std::fmt::Display) -> Response {
    (StatusCode::BAD_GATEWAY, format!("upstream: {e}")).into_response()
}

/// The qBittorrent session cookie, logging in when there is none or when `stale` is
/// still the current one (a 403 on it). Concurrent callers share one login.
async fn qbit_cookie(
    client: &Upstream,
    base: &Url,
    inject: &Inject,
    stale: Option<&str>,
) -> anyhow::Result<String> {
    let Inject::Qbit {
        user,
        pass,
        session,
    } = inject
    else {
        unreachable!("qbit_cookie on a non-qBittorrent inject")
    };
    let mut cur = session.lock().await;
    match &*cur {
        QbitSession::Cookie(c) if stale != Some(c.as_str()) => return Ok(c.clone()),
        QbitSession::WrongPassword => {
            anyhow::bail!("qBittorrent login refused: wrong credentials, not retried until restart")
        }
        QbitSession::Refused(retry_at) if std::time::Instant::now() < *retry_at => {
            anyhow::bail!(
                "qBittorrent login refused, next try in {}s",
                retry_at
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs()
            )
        }
        _ => {}
    }
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("username", user)
        .append_pair("password", pass)
        .finish();
    let origin = base.origin().ascii_serialization();
    let res = client
        .0
        .post(format!(
            "{}/api/v2/auth/login",
            base.as_str().trim_end_matches('/')
        ))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("referer", &origin)
        .header("origin", &origin)
        .body(form)
        .send()
        .await?;
    let status = res.status();
    // No cookie on success is qBittorrent's auth bypass (whitelisted subnet). The cookie's
    // name is replayed as sent: `SID` up to 5.1, `QBT_SID_<port>` from 5.2.
    let set = res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or("")
        .trim()
        .to_string();
    let text = res.text().await?;
    // Up to 5.1: 200 `Ok.` / 200 `Fails.`; from 5.2: 204 empty / 401.
    let ok =
        status == reqwest::StatusCode::NO_CONTENT || (status.is_success() && text.trim() == "Ok.");
    if !ok {
        let wrong = status == reqwest::StatusCode::UNAUTHORIZED
            || (status.is_success() && text.trim() == "Fails.");
        *cur = if wrong {
            QbitSession::WrongPassword
        } else {
            QbitSession::Refused(std::time::Instant::now() + LOGIN_BACKOFF)
        };
        anyhow::bail!("qBittorrent login refused ({status}): {}", text.trim());
    }
    *cur = QbitSession::Cookie(set.clone());
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_string_contains, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn allowlist_table() {
        use Service::*;
        let (get, post, put, delete, head) = (
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::HEAD,
        );
        let table: &[(Service, &Method, &str, bool)] = &[
            // qBittorrent: upstream reads only.
            (Qbit, &get, "/api/v2/app/version", true),
            (Qbit, &get, "/api/v2/app/webapiVersion", false),
            (Qbit, &get, "/api/v2/app/preferences", true),
            (Qbit, &get, "/api/v2/torrents/info", true),
            (Qbit, &get, "/api/v2/torrents/properties", false),
            (Qbit, &get, "/api/v2/torrents/files", false),
            (Qbit, &get, "/api/v2/torrents/categories", false),
            (Qbit, &get, "/api/v2/torrents/tags", false),
            (Qbit, &get, "/api/v2/torrents/export", true),
            (Qbit, &post, "/api/v2/torrents/info", true),
            (Qbit, &post, "/api/v2/torrents/export", true),
            (Qbit, &post, "/api/v2/torrents/add", false),
            (Qbit, &get, "/api/v2/torrents/add", false),
            (Qbit, &post, "/api/v2/torrents/properties", false),
            (Qbit, &post, "/api/v2/torrents/delete", false),
            (Qbit, &get, "/api/v2/torrents/delete", false),
            (Qbit, &get, "/api/v2/torrents/stop", false),
            (Qbit, &post, "/api/v2/auth/login", false),
            (Qbit, &head, "/api/v2/torrents/info", false),
            (Qbit, &get, "/api/v2/torrents/info/../delete", false),
            (Qbit, &get, "/api/v2/torrents/info/%2e%2e/delete", false),
            (Qbit, &get, "/api/v2/torrents/info\\..\\delete", false),
            (Qbit, &get, "/api/v2/torrents/infox", false),
            // plex.tv (the proxy also checks the host): the reads only.
            (PlexTv, &get, "/api/resources", true),
            (PlexTv, &post, "/api/resources", false),
            (PlexTv, &get, "/api/resources/x", false),
            (PlexTv, &get, "/api/servers/m1/shared_servers", false),
            // Plex: exactly the reads Scryer makes.
            (Plex, &get, "/identity", true),
            (Plex, &get, "/library/sections", true),
            (Plex, &get, "/library/sections/1/all", true),
            (Plex, &get, "/library/metadata/123", true),
            (Plex, &get, "/library/sections/1/refresh", false),
            (Plex, &get, "/library/sections/abc/refresh", false),
            (Plex, &get, "/Library/Sections/1/Refresh", false),
            (Plex, &get, "/library/sections/1%2Frefresh", false),
            (Plex, &get, "//library/sections/1/refresh", false),
            (Plex, &get, "/library/sections/1/./refresh", false),
            (Plex, &get, "/library/metadata/5/refresh", false),
            (Plex, &get, "/library/sections/1/refreshx", false),
            (Plex, &get, "/:/scrobble", false),
            (Plex, &get, "/:/timeline", false),
            (Plex, &get, "/video/:/transcode/universal/start", false),
            (Plex, &get, "/%3A/scrobble", false),
            (Plex, &get, "/status/sessions/terminate", false),
            (Plex, &get, "/player/playback/play", false),
            (Plex, &get, "/butler/CleanOldBundles", false),
            // Plex actions that are PUTs in the API, refused as GETs too (final check).
            (Plex, &get, "/library/sections/1/emptyTrash", false),
            (Plex, &get, "/library/sections/1/analyze", false),
            (Plex, &get, "/library/metadata/5/analyze", false),
            (Plex, &get, "/library/metadata/5/unmatch", false),
            (Plex, &get, "/library/metadata/5/match", false),
            (Plex, &get, "/library/metadata/5/split", false),
            (Plex, &get, "/library/metadata/5/merge", false),
            (Plex, &get, "/library/optimize", false),
            (Plex, &get, "/library/clean/bundles", false),
            (Plex, &get, "/updater/apply", false),
            (Plex, &get, "/library/metadata/5/matches", false),
            (Plex, &get, "/library/metadata/5/children", false),
            (Plex, &get, "/library/metadata/5/allLeaves", true),
            (Plex, &get, "/library/metadata/5,6,7", true),
            (Plex, &get, "/library/metadata/5,,7", false),
            (Plex, &get, "/library/sections/1/recentlyAdded", true),
            (Plex, &get, "/status/sessions", true),
            (Plex, &get, "/status/sessions/history/all", true),
            (Plex, &get, "/accounts", false),
            (Plex, &get, "/system/agents", false),
            (Plex, &put, "/library/sections", false),
            (Plex, &post, "/library/sections/1/all", false),
            (Plex, &delete, "/library/metadata/123", false),
            // Prowlarr.
            (Prowlarr, &get, "/api/v1/indexer", true),
            (Prowlarr, &get, "/api/v1/system/status", true),
            (Prowlarr, &get, "/api/v1/appprofile", true),
            (Prowlarr, &get, "/12/api", true),
            (Prowlarr, &get, "/12/download", true),
            (Prowlarr, &delete, "/api/v1/indexer/3", false),
            (Prowlarr, &post, "/api/v1/indexer", false),
            (Prowlarr, &post, "/12/api", false),
            (Prowlarr, &get, "/api/v1/command", false),
            (Prowlarr, &get, "/x/api", false),
            (Prowlarr, &get, "/12/apix", false),
            (Prowlarr, &get, "/12/api/../../api/v1/command", false),
            (Prowlarr, &get, "/api/v1/indexer/../command", false),
            // Sonarr/Radarr: exactly the reads Scryer's SourceImport makes (final check).
            (Sonarr, &get, "/api", true),
            (Sonarr, &get, "/api/v3/system/status", true),
            (Sonarr, &get, "/api/v3/rootfolder", true),
            (Sonarr, &get, "/api/v3/downloadclient", true),
            (Sonarr, &get, "/api/v3/downloadclient/7", true),
            (Sonarr, &get, "/api/v3/indexer", true),
            (Sonarr, &get, "/api/v3/config/naming", true),
            (Sonarr, &get, "/api/v3/config/mediamanagement", true),
            (Sonarr, &get, "/api/v3/metadata", true),
            (Sonarr, &get, "/api/v3/qualityprofile", true),
            (Sonarr, &get, "/api/v3/series", true),
            (Sonarr, &get, "/api/v3/episode", true),
            (Radarr, &get, "/api/v3/movie", true),
            (Sonarr, &get, "/api/v3/history", true),
            (Sonarr, &get, "/api/v3/history/since", false),
            (Sonarr, &post, "/api/v3/history/failed/7", false),
            (Sonarr, &get, "/api/v3/downloadclient/x", false),
            (Sonarr, &get, "/api/v3/release", false),
            (Sonarr, &get, "/api/v3/command", false),
            (Sonarr, &post, "/api/v3/command", false),
            (Sonarr, &put, "/api/v3/series", false),
            (Radarr, &delete, "/api/v3/movie", false),
            (Radarr, &post, "/api/v3/movie", false),
            (Radarr, &get, "/api/v3/movie/../command", false),
            // Seerr: the request list Scryer's importSeerrRequests reads, nothing else (P89).
            (Seerr, &get, "/api/v1/request", true),
            (Seerr, &post, "/api/v1/request", false),
            (Seerr, &put, "/api/v1/request/1", false),
            (Seerr, &delete, "/api/v1/request/1", false),
            (Seerr, &post, "/api/v1/request/1/approve", false),
            (Seerr, &get, "/api/v1/request/1", false),
            (Seerr, &get, "/api/v1/request/count", false),
            (Seerr, &get, "/api/v1/user", false),
            (Seerr, &get, "/api/v1/settings/main", false),
            (Seerr, &get, "/api/v1/request/../settings/main", false),
            (Seerr, &get, "/api/v1/requestx", false),
        ];
        for (svc, m, p, want) in table {
            assert_eq!(allowed(*svc, m, p), *want, "{svc:?} {m} {p}");
        }
    }

    #[test]
    fn strip_credentials_keeps_the_rest_verbatim() {
        assert_eq!(
            strip_credentials("t=search&apikey=x&q=a+b%20c&X-Plex-Token=t&APIKEY=y&x-api-key=z"),
            "t=search&q=a+b%20c"
        );
        assert_eq!(strip_credentials(""), "");
    }

    fn req(m: Method, uri: &str, headers: &[(&str, &str)], body: &str) -> Request {
        let mut b = Request::builder().method(m).uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(Body::from(body.to_string())).unwrap()
    }

    fn recorder() -> (tempfile::TempDir, Recorder) {
        let dir = tempfile::tempdir().unwrap();
        let rec = Recorder::open(&dir.path().join("rec.db")).unwrap();
        (dir, rec)
    }

    /// A credential-bearing answer is never served in slices or in a form the masking
    /// cannot read: no range or conditional header goes upstream, a 206 is refused, and a
    /// config read that is not JSON is dropped (502).
    #[tokio::test]
    async fn forward_serves_whole_redactable_answers_only() {
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/downloadclient"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("<c><password>hunter2</password></c>"),
            )
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v3/indexer"))
            .respond_with(ResponseTemplate::new(206).set_body_string("{\"apiKey\": \"idx"))
            .mount(&up)
            .await;
        let base = Url::parse(&up.uri()).unwrap();
        let (c, arr) = (
            upstream_client(),
            Inject::Arr {
                service: Service::Sonarr,
                api_key: "real".into(),
            },
        );
        let sliced = [
            ("range", "bytes=0-5"),
            ("if-range", "x"),
            ("if-none-match", "\"e\""),
            ("if-modified-since", "Mon, 01 Jan 2024 00:00:00 GMT"),
            ("accept", "application/xml"),
        ];
        for p in ["/api/v3/downloadclient", "/api/v3/indexer"] {
            let res = forward(&c, &base, &arr, &rec, req(Method::GET, p, &sliced, "")).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{p}");
            let b = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&b).contains("hunter2"));
        }
        for r in up.received_requests().await.unwrap() {
            for h in ["range", "if-range", "if-none-match", "if-modified-since"] {
                assert!(!r.headers.contains_key(h), "{h} relayed to {}", r.url);
            }
            assert_eq!(r.headers["accept"], "application/json", "{}", r.url);
        }
    }

    #[tokio::test]
    async fn forward_refused_never_reaches_upstream() {
        let up = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&up)
            .await;
        let base = Url::parse(&up.uri()).unwrap();
        let c = upstream_client();
        let prowlarr = Inject::Prowlarr {
            api_key: "real".into(),
        };
        let qbit = Inject::qbit("u", "p");
        let sonarr = Inject::Arr {
            service: Service::Sonarr,
            api_key: "real".into(),
        };
        let (_dir, rec) = recorder();
        for query in [
            "",
            "?page=1",
            "?eventType=1",
            "?eventType=3&EventType=1",
            "?eventType=3&%65ventType=1",
        ] {
            let uri = format!("/api/v3/history{query}");
            let res = forward(&c, &base, &sonarr, &rec, req(Method::GET, &uri, &[], "")).await;
            assert_eq!(res.status(), StatusCode::OK, "{uri}");
        }
        assert_eq!(rec.after(0, 10).unwrap().len(), 5, "history beyond imports");
        assert!(imports_only("page=1&pageSize=250&sortKey=date&eventType=3"));
        let (_dir, rec) = recorder();
        for (inject, m, uri) in [
            (&prowlarr, Method::DELETE, "/api/v1/indexer/3"),
            (&prowlarr, Method::GET, "/api/v1/command"),
            (&qbit, Method::POST, "/api/v2/torrents/add"),
            (&qbit, Method::POST, "/api/v2/torrents/delete"),
        ] {
            let res = forward(&c, &base, inject, &rec, req(m, uri, &[], "")).await;
            // Answered locally like any other write (spec: recorded, answered 200).
            assert_eq!(res.status(), StatusCode::OK, "{uri}");
        }
        let got = rec.after(0, 10).unwrap();
        assert_eq!(got.len(), 4, "every refusal is on the timeline");
        assert_eq!(got[0].1.service, Service::Prowlarr);
        assert_eq!(got[0].1.method, "DELETE");
        assert_eq!(got[0].1.path, "/api/v1/indexer/3");
        assert_eq!(got[3].1.service, Service::Qbit);
        assert!(got.iter().all(|(_, r)| r.note == "refused"));
    }

    #[tokio::test]
    async fn forward_prowlarr_injects_key_and_strips_the_callers() {
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/prefix/12/api"))
            .and(query_param("t", "search"))
            .and(header("x-api-key", "real"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "upstream=1")
                    .set_body_raw("<rss/>", "application/rss+xml"),
            )
            .expect(1)
            .mount(&up)
            .await;
        // A base with a path prefix keeps it.
        let base = Url::parse(&format!("{}/prefix/", up.uri())).unwrap();
        let res = forward(
            &upstream_client(),
            &base,
            &Inject::Prowlarr {
                api_key: "real".into(),
            },
            &rec,
            req(
                Method::GET,
                "/12/api?t=search&apikey=dummy",
                &[
                    ("x-api-key", "dummy"),
                    ("cookie", "c=1"),
                    ("authorization", "Basic x"),
                    ("origin", "http://gateway"),
                    ("x-http-method-override", "DELETE"),
                    ("accept", "application/xml"),
                ],
                "",
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers().get("set-cookie").is_none());
        assert_eq!(res.headers()["content-type"], "application/rss+xml");
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(&body[..], b"<rss/>");
        let got = &up.received_requests().await.unwrap()[0];
        assert_eq!(got.url.query(), Some("t=search"));
        assert_eq!(got.headers.get_all("x-api-key").iter().count(), 1);
        assert_eq!(got.headers["accept"], "application/xml");
        for h in [
            "cookie",
            "authorization",
            "origin",
            "x-http-method-override",
        ] {
            assert!(got.headers.get(h).is_none(), "{h} leaked upstream");
        }
    }

    #[tokio::test]
    async fn forward_hands_back_a_redirect_unfollowed() {
        // A followed cross-host redirect would carry the injected X-Api-Key along.
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        let elsewhere = format!("{}/tracker/file.torrent", up.uri());
        Mock::given(method("GET"))
            .and(path("/12/download"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", elsewhere.as_str()))
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(path("/tracker/file.torrent"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&up)
            .await;
        let res = forward(
            &upstream_client(),
            &Url::parse(&up.uri()).unwrap(),
            &Inject::Prowlarr {
                api_key: "real".into(),
            },
            &rec,
            req(Method::GET, "/12/download?link=x", &[], ""),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FOUND);
        assert_eq!(res.headers()["location"], elsewhere.as_str());
    }

    #[tokio::test]
    async fn forward_plex_replaces_the_callers_token() {
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/library/sections"))
            .and(header("x-plex-token", "real"))
            .and(header("x-plex-client-identifier", "scryer"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&up)
            .await;
        let res = forward(
            &upstream_client(),
            &Url::parse(&up.uri()).unwrap(),
            &Inject::Plex {
                token: "real".into(),
            },
            &rec,
            req(
                Method::GET,
                "/library/sections?X-Plex-Token=theirs",
                &[
                    ("x-plex-token", "theirs"),
                    ("x-plex-client-identifier", "scryer"),
                ],
                "",
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let got = &up.received_requests().await.unwrap()[0];
        assert_eq!(got.url.query(), None);
        assert_eq!(got.headers.get_all("x-plex-token").iter().count(), 1);
    }

    #[tokio::test]
    async fn forward_qbit_logs_in_once_and_sends_post_reads_as_get() {
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .and(body_string_contains("username=u%26x"))
            .and(body_string_contains("password=p"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=s1; HttpOnly; path=/")
                    .set_body_string("Ok."),
            )
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/torrents/info"))
            .and(query_param("category", "scryer"))
            .and(header("cookie", "SID=s1"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .expect(2)
            .mount(&up)
            .await;
        let base = Url::parse(&up.uri()).unwrap();
        let (c, inject) = (upstream_client(), Inject::qbit("u&x", "p"));
        let post = req(
            Method::POST,
            "/api/v2/torrents/info",
            &[
                ("content-type", "application/x-www-form-urlencoded"),
                ("cookie", "SID=scryers-own"),
            ],
            "category=scryer",
        );
        assert_eq!(
            forward(&c, &base, &inject, &rec, post).await.status(),
            StatusCode::OK
        );
        let get = req(
            Method::GET,
            "/api/v2/torrents/info?category=scryer",
            &[],
            "",
        );
        assert_eq!(
            forward(&c, &base, &inject, &rec, get).await.status(),
            StatusCode::OK
        );
        let reqs = up.received_requests().await.unwrap();
        let posts: Vec<_> = reqs.iter().filter(|r| r.method.as_str() != "GET").collect();
        assert_eq!(posts.len(), 1, "only the gateway's own login is a POST");
        assert_eq!(posts[0].url.path(), "/api/v2/auth/login");
    }

    #[tokio::test]
    async fn forward_qbit_logs_in_again_once_on_403() {
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=stale")
                    .set_body_string("Ok."),
            )
            .up_to_n_times(1)
            .mount(&up)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=fresh")
                    .set_body_string("Ok."),
            )
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/app/version"))
            .and(header("cookie", "SID=stale"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/app/version"))
            .and(header("cookie", "SID=fresh"))
            .respond_with(ResponseTemplate::new(200).set_body_string("v5.0.0"))
            .mount(&up)
            .await;
        let res = forward(
            &upstream_client(),
            &Url::parse(&up.uri()).unwrap(),
            &Inject::qbit("u", "p"),
            &rec,
            req(Method::GET, "/api/v2/app/version", &[], ""),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(&body[..], b"v5.0.0");
    }

    #[tokio::test]
    async fn forward_qbit_refused_login_is_not_retried_on_the_next_call() {
        // qBittorrent bans the client IP after 5 failed logins; a queue poll must not
        // burn one per call. Wrong password: never again. Banned (403): not before
        // the backoff.
        for (status, body, sticky) in [
            (200, "Fails.", true),
            // 5.2+: a wrong password is a 401.
            (401, "", true),
            (403, "Your IP address has been banned.", false),
        ] {
            let (_dir, rec) = recorder();
            let up = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/v2/auth/login"))
                .respond_with(ResponseTemplate::new(status).set_body_string(body))
                .expect(1)
                .mount(&up)
                .await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200))
                .expect(0)
                .mount(&up)
                .await;
            let (c, inject) = (upstream_client(), Inject::qbit("u", "wrong"));
            let base = Url::parse(&up.uri()).unwrap();
            for _ in 0..2 {
                let get = req(Method::GET, "/api/v2/app/version", &[], "");
                let res = forward(&c, &base, &inject, &rec, get).await;
                assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{body}");
            }
            let Inject::Qbit { session, .. } = &inject else {
                unreachable!()
            };
            match (&*session.lock().await, sticky) {
                (QbitSession::WrongPassword, true) | (QbitSession::Refused(_), false) => {}
                _ => panic!("{body}: wrong password must never be retried, a ban only waits"),
            }
        }
    }

    #[tokio::test]
    async fn forward_qbit_retries_a_banned_login_after_the_backoff() {
        let (_dir, rec) = recorder();
        let up = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=s1")
                    .set_body_string("Ok."),
            )
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/app/version"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&up)
            .await;
        let inject = Inject::qbit("u", "p");
        let Inject::Qbit { session, .. } = &inject else {
            unreachable!()
        };
        // The backoff has run out.
        *session.lock().await = QbitSession::Refused(std::time::Instant::now());
        let get = req(Method::GET, "/api/v2/app/version", &[], "");
        let res = forward(
            &upstream_client(),
            &Url::parse(&up.uri()).unwrap(),
            &inject,
            &rec,
            get,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
    }
}
