//! `GET /events?after=<seq>&limit=<n>` for the checker, `GET /healthz`.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::auth::{bearer, token_eq};
use crate::journal::{FsEvent, Journal};

const MAX_LIMIT: usize = 5000;

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    after: u64,
    limit: Option<usize>,
}

#[derive(Serialize)]
struct Item {
    seq: u64,
    event: FsEvent,
}

/// `/events` wants `Authorization: Bearer <token>`; `/healthz` is open (kubelet probes).
pub fn router(j: Arc<Journal>, token: String) -> Router {
    Router::new()
        .route("/events", get(events))
        .with_state((j, Arc::new(token)))
        .route("/healthz", get(|| async { "ok" }))
}

async fn events(
    State((j, token)): State<(Arc<Journal>, Arc<String>)>,
    headers: HeaderMap,
    Query(q): Query<Page>,
) -> Result<Json<Vec<Item>>, (StatusCode, &'static str)> {
    if !bearer(&headers).is_some_and(|t| token_eq(t, &token)) {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let limit = q.limit.unwrap_or(500).min(MAX_LIMIT);
    // ponytail: a short SQLite read on the async thread; spawn_blocking if pages get big.
    match j.events_after(q.after, limit) {
        Ok(v) => Ok(Json(
            v.into_iter()
                .map(|(seq, event)| Item { seq, event })
                .collect(),
        )),
        Err(e) => {
            eprintln!("events: {e:#}");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "internal error"))
        }
    }
}

/// Binds `addr`, prints the bound address on stdout (`events listening on ...`,
/// so `--listen 127.0.0.1:0` is usable), then serves until `shutdown` resolves.
pub async fn serve(
    addr: SocketAddr,
    j: Arc<Journal>,
    token: String,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let l = tokio::net::TcpListener::bind(addr).await?;
    println!("events listening on {}", l.local_addr()?);
    axum::serve(l, router(j, token))
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{FsEvent, FsOp, Journal};
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use std::sync::Arc;
    use tower::ServiceExt;

    const TOKEN: &str = "events-token-0123";

    async fn get(app: axum::Router, uri: &str) -> serde_json::Value {
        let res = app
            .oneshot(
                Request::get(uri)
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(res.status().is_success(), "{uri}: {}", res.status());
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn events_after_endpoint_pages() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::open(&d.path().join("j.db")).unwrap();
        for p in ["/a", "/b", "/c"] {
            j.append(&FsEvent {
                at: chrono::Utc::now(),
                op: FsOp::Unlink,
                path: p.into(),
                path2: None,
                size: Some(1),
                result: "ok".into(),
            })
            .unwrap();
        }
        let app = router(Arc::new(j), TOKEN.into());

        let page = get(app.clone(), "/events?after=0&limit=2").await;
        let seqs: Vec<u64> = page
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, [1, 2]);
        assert_eq!(page[1]["event"]["path"], "/b");
        assert_eq!(page[1]["event"]["op"], "unlink");

        let rest = get(app.clone(), "/events?after=2").await;
        assert_eq!(rest.as_array().unwrap().len(), 1);
        assert_eq!(rest[0]["seq"], 3);
        assert_eq!(rest[0]["event"]["path"], "/c");

        assert!(
            get(app.clone(), "/events?after=3")
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
        let res = app
            .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert!(res.status().is_success());
    }

    async fn status(app: &axum::Router, uri: &str, auth: Option<&str>) -> (u16, String) {
        let mut b = Request::get(uri);
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        let res = app
            .clone()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let st = res.status().as_u16();
        let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (st, String::from_utf8_lossy(&body).into_owned())
    }

    /// `/events` wants the bearer token (no token, a wrong one, another scheme: 401);
    /// `/healthz` stays open for the kubelet probes.
    #[tokio::test]
    async fn events_need_the_bearer_token() {
        let d = tempfile::tempdir().unwrap();
        let app = router(
            Arc::new(Journal::open(&d.path().join("j.db")).unwrap()),
            TOKEN.into(),
        );
        for auth in [
            None,
            Some("Bearer wrong"),
            Some("Bearer "),
            Some(TOKEN),
            Some("Basic ZXZlbnRzLXRva2VuLTAxMjM="),
            Some("Bearer events-token-01234"),
        ] {
            assert_eq!(status(&app, "/events", auth).await.0, 401, "{auth:?}");
        }
        let ok = format!("Bearer {TOKEN}");
        assert_eq!(status(&app, "/events", Some(&ok)).await.0, 200);
        assert_eq!(status(&app, "/healthz", None).await, (200, "ok".into()));
    }

    /// A journal failure is logged, not echoed: the body names nothing internal.
    #[tokio::test]
    async fn journal_error_body_is_generic() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("j.db");
        let j = Journal::open(&db).unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("DROP TABLE events")
            .unwrap();
        let app = router(Arc::new(j), TOKEN.into());
        let (st, body) = status(&app, "/events", Some(&format!("Bearer {TOKEN}"))).await;
        assert_eq!(st, 500);
        assert_eq!(body, "internal error");
    }
}
