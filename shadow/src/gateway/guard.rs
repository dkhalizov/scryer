//! The gateway's door. Every route but `/healthz` wants `SHADOW_GATEWAY_TOKEN`, taken
//! in whatever form the upstream the route stands in for takes its own key, because
//! Scryer's plugins hold the token where they would hold that key: `X-Api-Key` or
//! `apikey` (arrs, Prowlarr), `X-Plex-Token` header or query (Plex), a bearer token
//! (qBittorrent API key, `/report`), HTTP basic with the token as password (`/report`
//! in a browser), or the qBittorrent session cookie a login with the token as password
//! earns. Compared in constant time. The credential is then stripped from the request,
//! so no handler records it, and each proxy injects the real key itself.
//!
//! On the way out, an answer carrying any real key (the arrs', Prowlarr's, Plex's,
//! qBittorrent's password) is recorded (`secret_leak`) and replaced by a 502: the last
//! check, after each proxy's own masking and rewriting.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, COOKIE, SET_COOKIE, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;

use super::allowlist::{BODY_LIMIT, strip_credentials};
use super::record::{Recorded, Recorder, Service};
use super::torrent::sha1_hex;
use crate::auth::token_eq;

const QBIT_LOGIN: &str = "/qbit/api/v2/auth/login";

pub struct Guard {
    token: String,
    /// The real keys no answer may carry (empty ones left out).
    secrets: Vec<String>,
    rec: Arc<Recorder>,
    /// The qBittorrent session id a login with the token earns. Derived, not stored,
    /// so a gateway restart leaves Scryer's session valid.
    sid: String,
}

impl Guard {
    pub fn new(token: String, secrets: Vec<String>, rec: Arc<Recorder>) -> Guard {
        let sid = sha1_hex(format!("scryer-shadow qbit session\n{token}").as_bytes());
        let secrets = secrets.into_iter().filter(|s| !s.is_empty()).collect();
        Guard {
            token,
            secrets,
            rec,
            sid,
        }
    }
}

/// The credentials a request carries, in every form the upstreams take.
fn presented(req: &Request) -> Vec<String> {
    let h = req.headers();
    let text = |n| h.get(n).and_then(|v: &HeaderValue| v.to_str().ok());
    let mut out: Vec<String> = ["x-api-key", "x-plex-token"]
        .into_iter()
        .filter_map(|n| text(n).map(String::from))
        .collect();
    match text(AUTHORIZATION.as_str()) {
        Some(a) if a.starts_with("Bearer ") => out.push(a["Bearer ".len()..].into()),
        Some(a) if a.starts_with("Basic ") => {
            let pass = base64::engine::general_purpose::STANDARD
                .decode(a["Basic ".len()..].trim())
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|up| up.split_once(':').map(|(_, p)| p.to_string()));
            out.extend(pass);
        }
        _ => {}
    }
    let query = req.uri().query().unwrap_or("");
    out.extend(
        url::form_urlencoded::parse(query.as_bytes())
            .filter(|(k, _)| matches!(k.to_ascii_lowercase().as_str(), "apikey" | "x-plex-token"))
            .map(|(_, v)| v.into_owned()),
    );
    out
}

fn sid_cookie(req: &Request) -> Option<&str> {
    let c = req.headers().get(COOKIE)?.to_str().ok()?;
    c.split(';')
        .filter_map(|p| p.trim().strip_prefix("SID="))
        .next()
}

/// The request without any credential (headers, cookie, query parameters).
pub(super) fn stripped(mut req: Request) -> Request {
    for h in [AUTHORIZATION, COOKIE] {
        req.headers_mut().remove(h);
    }
    for h in ["x-api-key", "x-plex-token"] {
        req.headers_mut().remove(h);
    }
    if let Some(q) = req.uri().query() {
        let q = strip_credentials(q);
        let pq = match q.as_str() {
            "" => req.uri().path().to_string(),
            q => format!("{}?{q}", req.uri().path()),
        };
        let mut parts = req.uri().clone().into_parts();
        parts.path_and_query = pq.parse().ok();
        if let Ok(u) = Uri::from_parts(parts) {
            *req.uri_mut() = u;
        }
    }
    req
}

/// qBittorrent's login, answered here: the token as password earns the session cookie,
/// anything else `Fails.` (what qBittorrent answers a wrong password). Never recorded.
async fn qbit_login(g: &Guard, req: Request) -> Response {
    let query = req.uri().query().unwrap_or("").to_string();
    let body = axum::body::to_bytes(req.into_body(), 64 << 10)
        .await
        .unwrap_or_default();
    let fields = [query.as_bytes(), &body].concat();
    let ok = url::form_urlencoded::parse(&fields)
        .any(|(k, v)| k == "password" && token_eq(&v, &g.token));
    if !ok {
        return "Fails.".into_response();
    }
    (
        [(SET_COOKIE, format!("SID={}; HttpOnly; path=/", g.sid))],
        "Ok.",
    )
        .into_response()
}

pub async fn guard(State(g): State<Arc<Guard>>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/healthz" {
        return next.run(req).await;
    }
    if path == QBIT_LOGIN {
        return qbit_login(&g, req).await;
    }
    let qbit = path.starts_with("/qbit/");
    let ok = presented(&req).iter().any(|t| token_eq(t, &g.token))
        || (qbit && sid_cookie(&req).is_some_and(|s| token_eq(s, &g.sid)));
    if ok {
        let (method, uri) = (req.method().to_string(), req.uri().clone());
        let res = next.run(stripped(req)).await;
        let (service, path) = match service_of(uri.path()) {
            Some((s, p)) => (Some(s), p),
            None => (None, uri.path()),
        };
        let query = uri.query().unwrap_or("");
        return checked(&g.secrets, &g.rec, service, &method, path, query, res).await;
    }
    if qbit {
        // qBittorrent's answer to a missing session; its client logs in again on it.
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    (
        StatusCode::UNAUTHORIZED,
        [(WWW_AUTHENTICATE, "Basic realm=\"scryer-shadow\"")],
        "unauthorized",
    )
        .into_response()
}

/// `res`, unless its headers or body carry one of `secrets` (the real keys); else a
/// 502, recorded as `secret_leak` under `service` when there is one.
pub(super) async fn checked(
    secrets: &[String],
    rec: &Recorder,
    service: Option<Service>,
    method: &str,
    path: &str,
    query: &str,
    res: Response,
) -> Response {
    let (parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return (StatusCode::BAD_GATEWAY, "answer unreadable").into_response();
    };
    let carries = |b: &[u8], k: &str| b.windows(k.len()).any(|w| w == k.as_bytes());
    let leak = secrets
        .iter()
        .any(|k| carries(&bytes, k) || parts.headers.values().any(|v| carries(v.as_bytes(), k)));
    if !leak {
        return Response::from_parts(parts, bytes.into());
    }
    eprintln!("secret_leak: {method} {path}: an answer carried a real key; not passed on");
    if let Some(service) = service {
        let r = Recorded {
            at: chrono::Utc::now(),
            service,
            method: method.into(),
            path: path.into(),
            query: query.into(),
            body_sha1: None,
            note: "secret_leak".into(),
        };
        if let Err(e) = rec.record(&r) {
            eprintln!("secret_leak: record: {e}");
        }
    }
    (
        StatusCode::BAD_GATEWAY,
        "upstream answer carried a real credential; not passed on (recorded)",
    )
        .into_response()
}

/// The proxied service a gateway path belongs to, and the path the upstream sees.
fn service_of(path: &str) -> Option<(Service, &str)> {
    [
        ("/sonarr/", Service::Sonarr),
        ("/radarr/", Service::Radarr),
        ("/qbit/", Service::Qbit),
        ("/prowlarr/", Service::Prowlarr),
        ("/plex/", Service::Plex),
        ("/seerr/", Service::Seerr),
    ]
    .into_iter()
    .find(|(p, _)| path.starts_with(p))
    .map(|(p, s)| (s, &path[p.len() - 1..]))
}
