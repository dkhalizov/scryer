//! Plex proxy. Scryer holds the gateway token as its Plex token (the guard checks and
//! strips it). Reads pass through `forward` (an allowlist of the GETs Scryer makes, the
//! real token).
//! A section partial scan (`/library/sections/{key}/refresh?path=...`, what Scryer
//! sends after an import) is recorded with note `plex_refresh` and its `path` query,
//! which the checker turns into a `PlexRefresh` action. That path is already in Plex's
//! spelling: Scryer maps it through the connection's path mappings, so
//! `/library/sections` passes through unchanged (D117); any other non-GET is recorded
//! with note `write`. Both are answered `200` empty and never forwarded. Every other
//! call, side-effect GETs included, goes to `forward`, which refuses and records them.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use url::Url;

use super::allowlist::{BODY_LIMIT, Inject, Upstream, forward};
use super::record::{Recorded, Recorder, Service};
use super::torrent::sha1_hex;

pub struct PlexState {
    pub client: Upstream,
    pub base: Url,
    /// `Inject::Plex` with the real token.
    pub inject: Inject,
    pub rec: Arc<Recorder>,
}

/// The router Task 11 mounts at `/plex`; it answers every path itself.
pub fn plex_router(state: Arc<PlexState>) -> Router {
    Router::new().fallback(handle).with_state(state)
}

async fn handle(State(s): State<Arc<PlexState>>, req: Request) -> Response {
    let note = match req.method() {
        _ if section_refresh(req.uri().path()) => "plex_refresh",
        &Method::GET => return forward(&s.client, &s.base, &s.inject, &s.rec, req).await,
        _ => "write",
    };
    let (parts, body) = req.into_parts();
    // A body too large to hash is still recorded, without its hash.
    let body_sha1 = axum::body::to_bytes(body, BODY_LIMIT)
        .await
        .ok()
        .filter(|b| !b.is_empty())
        .map(|b| sha1_hex(&b));
    let r = Recorded {
        at: chrono::Utc::now(),
        service: Service::Plex,
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        body_sha1,
        note: note.into(),
    };
    match s.rec.record(&r) {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("record: {e}")).into_response(),
    }
}

/// `/library/sections/{key}/refresh`, the only label this router adds; anything it
/// misses still falls to `forward`, which refuses every refresh-shaped path.
fn section_refresh(path: &str) -> bool {
    matches!(
        path.split('/').collect::<Vec<_>>()[..],
        ["", "library", "sections", key, "refresh"] if !key.is_empty()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::allowlist::{allowed, upstream_client};
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode};
    use tower::ServiceExt;
    use wiremock::matchers::{any, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TOKEN: &str = "REALPLEXTOKEN0123";

    struct Fx {
        plex: MockServer,
        app: Router,
        rec: Arc<Recorder>,
        _dir: tempfile::TempDir,
    }

    async fn fx() -> Fx {
        let plex = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::open(&dir.path().join("rec.db")).unwrap());
        let state = PlexState {
            client: upstream_client(),
            base: Url::parse(&plex.uri()).unwrap(),
            inject: Inject::Plex {
                token: TOKEN.into(),
            },
            rec: rec.clone(),
        };
        let app = Router::new().nest("/plex", plex_router(Arc::new(state)));
        Fx {
            plex,
            app,
            rec,
            _dir: dir,
        }
    }

    impl Fx {
        async fn call(&self, m: Method, uri: &str, body: &str) -> (StatusCode, Vec<u8>) {
            let req = Request::builder()
                .method(m)
                .uri(format!("/plex{uri}"))
                .header("x-plex-token", "dummy")
                .header("accept", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let res = self.app.clone().oneshot(req).await.unwrap();
            let (parts, body) = res.into_parts();
            (
                parts.status,
                to_bytes(body, 1 << 20).await.unwrap().to_vec(),
            )
        }
        fn records(&self) -> Vec<Recorded> {
            self.rec
                .after(0, 100)
                .unwrap()
                .into_iter()
                .map(|(_, r)| r)
                .collect()
        }
        /// Plex saw allowlisted GETs only, each with the real token and never the
        /// caller's.
        async fn assert_only_reads(&self) {
            for r in self.plex.received_requests().await.unwrap() {
                assert_eq!(r.method.as_str(), "GET", "{}", r.url);
                assert!(
                    allowed(Service::Plex, &Method::GET, r.url.path()),
                    "{}",
                    r.url
                );
                assert_eq!(r.headers["x-plex-token"], TOKEN);
                assert!(
                    !r.url.as_str().to_ascii_lowercase().contains("token"),
                    "{}",
                    r.url
                );
            }
        }
    }

    #[tokio::test]
    async fn get_passes_with_injected_token() {
        let f = fx().await;
        Mock::given(method("GET"))
            .and(path("/library/sections"))
            .and(header("x-plex-token", TOKEN))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(r#"{"MediaContainer":{"size":0}}"#),
            )
            .expect(1)
            .mount(&f.plex)
            .await;
        let (s, b) = f
            .call(Method::GET, "/library/sections?X-Plex-Token=dummy", "")
            .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, br#"{"MediaContainer":{"size":0}}"#);
        assert!(f.records().is_empty());
        f.assert_only_reads().await;
    }

    #[tokio::test]
    async fn section_refresh_is_recorded_not_forwarded() {
        let f = fx().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&f.plex)
            .await;
        // What Scryer sends after an import (`external_identity.rs`, refresh_plex_paths):
        // the connection's path mappings have already turned the shadow path into
        // Plex's own (D117), so the recorded path is a Plex path.
        let q = "path=%2Fdata%2Ftv%2FShow+Name";
        for m in [Method::GET, Method::PUT] {
            let (s, _) = f
                .call(
                    m,
                    &format!("/library/sections/2/refresh?{q}&X-Plex-Token=dummy"),
                    "",
                )
                .await;
            assert_eq!(s, StatusCode::OK);
        }
        let recs = f.records();
        assert_eq!(recs.len(), 2, "{recs:?}");
        for (r, m) in recs.iter().zip(["GET", "PUT"]) {
            assert_eq!(
                (r.service, r.method.as_str(), r.path.as_str()),
                (Service::Plex, m, "/library/sections/2/refresh")
            );
            assert_eq!((r.note.as_str(), r.query.as_str()), ("plex_refresh", q));
        }
    }

    #[tokio::test]
    async fn non_get_recorded_200() {
        let f = fx().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&f.plex)
            .await;
        for (m, p, body) in [
            (Method::PUT, "/library/metadata/1/refresh", ""),
            (Method::DELETE, "/library/metadata/1", ""),
            (Method::POST, "/playlists?type=video", "x"),
        ] {
            assert_eq!(
                f.call(m.clone(), p, body).await.0,
                StatusCode::OK,
                "{m} {p}"
            );
        }
        // Side-effect GETs go to `forward`, which refuses and records them.
        for p in ["/:/scrobble?key=1", "/library/metadata/1/refresh"] {
            assert_eq!(f.call(Method::GET, p, "").await.0, StatusCode::OK, "{p}");
        }
        let got: Vec<_> = f
            .records()
            .into_iter()
            .map(|r| (r.method, r.path, r.note, r.body_sha1.is_some()))
            .collect();
        let want = [
            ("PUT", "/library/metadata/1/refresh", "write", false),
            ("DELETE", "/library/metadata/1", "write", false),
            ("POST", "/playlists", "write", true),
            ("GET", "/:/scrobble", "refused", false),
            ("GET", "/library/metadata/1/refresh", "refused", false),
        ]
        .map(|(m, p, n, b)| (m.to_string(), p.to_string(), n.to_string(), b));
        assert_eq!(got, want);
    }
}
