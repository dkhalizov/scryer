//! The `gateway` subcommand: the recording proxies and the report on one port, plus
//! the pollers that fill the checker's store (every `--poll-secs`).

pub mod allowlist;
pub mod guard;
pub mod plex;
pub mod prowlarr;
pub mod proxy;
pub mod qbit;
pub mod record;
pub mod torrent;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use chrono::{DateTime, Duration, Utc};

use crate::GatewayArgs;
use crate::check::Http;
use crate::check::action::{Action, Store};
use crate::check::report::Ctx;
use crate::check::shadow::{
    Scryer, poll_fs_events, poll_gateway_records, poll_scryer_audit, poll_scryer_deletes,
    poll_scryer_monitored,
};
use crate::check::stack::{
    Catalog, merge_maintainerr_deletes, poll_bazarr, poll_maintainerr, poll_monitored, poll_radarr,
    poll_seerr, poll_sonarr,
};
use allowlist::{Inject, upstream_client};
use plex::{PlexState, plex_router};
use prowlarr::{Links, PrivacyCache, ProwlarrState, prowlarr_router};
use qbit::{QbitState, QbitView, qbit_router};
use record::Recorder;

/// Credentials, from the environment only (never a flag, so never in `ps` or a manifest).
pub struct Secrets {
    qbit_user: String,
    qbit_pass: String,
    prowlarr: String,
    plex: String,
    sonarr: String,
    radarr: String,
    bazarr: String,
    /// Maintainerr may run without an API key.
    maintainerr: Option<String>,
    seerr: String,
    scryer: String,
    /// shadowfs `/events` bearer token.
    events: String,
    /// What every caller of the gateway must present (Scryer's plugins hold it as their key).
    gateway: String,
}

impl Secrets {
    pub fn from_env() -> Result<Self> {
        Self::read(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }

    fn read(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let need = |k: &str| get(k).with_context(|| format!("{k} is not set"));
        Ok(Secrets {
            qbit_user: need("SHADOW_QBIT_USER")?,
            qbit_pass: need("SHADOW_QBIT_PASS")?,
            prowlarr: need("SHADOW_PROWLARR_KEY")?,
            plex: need("SHADOW_PLEX_TOKEN")?,
            sonarr: need("SHADOW_SONARR_KEY")?,
            radarr: need("SHADOW_RADARR_KEY")?,
            bazarr: need("SHADOW_BAZARR_KEY")?,
            maintainerr: get("SHADOW_MAINTAINERR_KEY"),
            seerr: need("SHADOW_SEERR_KEY")?,
            scryer: need("SHADOW_SCRYER_KEY")?,
            events: need("SHADOW_EVENTS_TOKEN")?,
            gateway: need("SHADOW_GATEWAY_TOKEN")?,
        })
    }
}

/// Reads every stack service and the shadow Scryer, read-only, into the store.
pub struct Pollers {
    store: Arc<Store>,
    rec: Arc<Recorder>,
    sonarr: Http,
    radarr: Http,
    bazarr: Http,
    maintainerr: Http,
    seerr: Http,
    fs: Http,
    scryer: Scryer,
    plex_roots: Vec<(String, String)>,
    bazarr_tz: i32,
    seerr_owner: u64,
}

fn logged<T>(name: &str, r: Result<T>) -> Option<T> {
    r.map_err(|e| eprintln!("poll {name}: {e:#}")).ok()
}

impl Pollers {
    /// How far back a stack poll reads past its last success: arr history rows are stamped
    /// by the arr, not by arrival, and a row is stored once (by `source_ref`).
    const OVERLAP: Duration = Duration::hours(1);

    fn insert(&self, name: &str, actions: &[Action]) -> Option<()> {
        logged(name, self.store.insert_many(actions).map(drop))
    }

    /// Stack history starts when the gateway first ran: what the stack did before the
    /// shadow existed has nothing to pair with.
    fn since(&self, name: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
        let parse = |c: Option<String>| {
            c.and_then(|c| DateTime::parse_from_rfc3339(&c).ok())
                .map(|t| t.with_timezone(&Utc))
        };
        let epoch = match parse(self.store.cursor("epoch")?) {
            Some(t) => t,
            None => {
                self.store.set_cursor("epoch", &now.to_rfc3339())?;
                now
            }
        };
        let last = parse(self.store.cursor(&format!("{name}_ok"))?);
        Ok(last.map_or(epoch, |l| (l - Self::OVERLAP).max(epoch)))
    }

    fn ok(&self, name: &str, now: DateTime<Utc>) {
        logged(
            name,
            self.store
                .set_cursor(&format!("{name}_ok"), &now.to_rfc3339()),
        );
    }

    fn num<T: std::str::FromStr + Default>(&self, name: &str) -> T {
        self.store
            .cursor(name)
            .ok()
            .flatten()
            .and_then(|c| c.parse().ok())
            .unwrap_or_default()
    }

    /// One pass. A source that fails is logged and retried next time; the others go on.
    /// The audit poll runs before the fs and gateway ones (they attach to its actions).
    pub async fn poll_once(&self, now: DateTime<Utc>) {
        let sonarr = async {
            let since = self.since("sonarr", now)?;
            poll_sonarr(&self.sonarr, &self.store, since).await
        };
        if let Some(a) = logged("sonarr", sonarr.await)
            && self.insert("sonarr", &a).is_some()
        {
            self.ok("sonarr", now);
        }
        let radarr = async {
            let since = self.since("radarr", now)?;
            poll_radarr(&self.radarr, &self.store, since).await
        };
        if let Some(a) = logged("radarr", radarr.await)
            && self.insert("radarr", &a).is_some()
        {
            self.ok("radarr", now);
        }
        let cat = Catalog::load(&self.sonarr, &self.radarr, &self.store).await;
        if let Some(cat) = logged("catalog", cat) {
            let bazarr = async {
                let since = self.since("bazarr", now)?;
                poll_bazarr(&self.bazarr, &cat, since, self.bazarr_tz).await
            };
            if let Some(a) = logged("bazarr", bazarr.await)
                && self.insert("bazarr", &a).is_some()
            {
                self.ok("bazarr", now);
            }
            if let Some(a) = logged("monitored", poll_monitored(&self.store, &cat, now)) {
                self.insert("monitored", &a);
            }
        }
        let maintainerr = async {
            let since = self.since("maintainerr", now)?;
            poll_maintainerr(&self.maintainerr, &self.store, since).await
        };
        if let Some(a) = logged("maintainerr", maintainerr.await)
            && self.insert("maintainerr", &a).is_some()
        {
            self.ok("maintainerr", now);
        }
        // Maintainerr deletes through the arrs, so each of its deletions also has an arr row:
        // merge them over the matcher's horizon (idempotent; covers a source that was down).
        let merged = merge_maintainerr_deletes(&self.store, now - Duration::days(7), now);
        logged("maintainerr merge", merged);
        let seerr = async {
            let since = self.since("seerr", now)?;
            poll_seerr(&self.seerr, since, self.seerr_owner).await
        };
        if let Some(a) = logged("seerr", seerr.await)
            && self.insert("seerr", &a).is_some()
        {
            self.ok("seerr", now);
        }

        let after: i64 = self.num("scryer_audit");
        if let Some((a, cursor)) =
            logged("scryer audit", poll_scryer_audit(&self.scryer, after).await)
            && self.insert("scryer audit", &a).is_some()
        {
            logged(
                "scryer audit",
                self.store.set_cursor("scryer_audit", &cursor.to_string()),
            );
            self.ok("scryer_audit", now);
        }
        let monitored = poll_scryer_monitored(&self.scryer, &self.store, now).await;
        if let Some(a) = logged("scryer monitored", monitored) {
            self.insert("scryer monitored", &a);
        }
        // After the stack polls and the audit poll: it reads the stack's deletes and the
        // shadow's imports.
        let deletes = poll_scryer_deletes(&self.scryer, &self.store, now).await;
        if logged("scryer deletes", deletes).is_some() {
            self.ok("scryer_deletes", now);
        }
        let after: u64 = self.num("fs_events");
        if let Some(cursor) = logged(
            "fs events",
            poll_fs_events(&self.fs, &self.store, after, now).await,
        ) {
            logged(
                "fs events",
                self.store.set_cursor("fs_events", &cursor.to_string()),
            );
            self.ok("fs_events", now);
        }
        let after: u64 = self.num("gateway_records");
        let recs = poll_gateway_records(&self.rec, &self.store, after, &self.plex_roots, now);
        if let Some((a, cursor)) = logged("gateway records", recs)
            && self.insert("gateway records", &a).is_some()
        {
            logged(
                "gateway records",
                self.store
                    .set_cursor("gateway_records", &cursor.to_string()),
            );
            self.ok("gateway_records", now);
        }
    }
}

/// A proxy that only forwards: the allowlisted reads pass, `forward` records the rest.
/// Sonarr/Radarr, for Scryer's SourceImport at bootstrap, and Seerr, for its request
/// import (P89): Scryer holds no real key and its NetworkPolicy reaches only the gateway.
struct Passthrough {
    client: allowlist::Upstream,
    base: url::Url,
    inject: Inject,
    rec: Arc<Recorder>,
}

fn passthrough_router(s: Passthrough) -> Router {
    Router::new()
        .fallback(
            |axum::extract::State(s): axum::extract::State<Arc<Passthrough>>,
             req: axum::extract::Request| async move {
                allowlist::forward(&s.client, &s.base, &s.inject, &s.rec, req).await
            },
        )
        .with_state(Arc::new(s))
}

/// The proxies, the report and the pollers, ready to serve.
pub struct Gateway {
    pub router: Router,
    pub pollers: Pollers,
    /// Scryer's egress proxy, when `--proxy-listen` is given.
    pub proxy: Option<(std::net::SocketAddr, Arc<proxy::Proxy>)>,
}

pub fn build(a: &GatewayArgs, k: Secrets) -> Result<Gateway> {
    let state: &PathBuf = &a.state;
    std::fs::create_dir_all(state)?;
    let store = Arc::new(Store::open(&state.join("actions.db"))?);
    let rec = Arc::new(Recorder::open(&state.join("records.db"))?);
    // The real keys no answer may carry (checked at the edge, `guard`).
    let real_keys = vec![
        k.qbit_pass.clone(),
        k.prowlarr.clone(),
        k.plex.clone(),
        k.sonarr.clone(),
        k.radarr.clone(),
        k.seerr.clone(),
    ];
    let qbit = Arc::new(QbitState {
        client: upstream_client(),
        base: a.qbit_url.clone(),
        inject: Inject::qbit(k.qbit_user, k.qbit_pass),
        rec: rec.clone(),
        view: QbitView::open(&state.join("qbit.db"))?,
        adopt: store.clone(),
        real_downloads: a.qbit_downloads.clone(),
        shadow_downloads: a.shadow_downloads.clone(),
    });
    let prowlarr = Arc::new(ProwlarrState {
        client: upstream_client(),
        base: a.prowlarr_url.clone(),
        inject: Inject::Prowlarr {
            api_key: k.prowlarr,
        },
        rec: rec.clone(),
        gateway_base: a.gateway_base.clone(),
        gateway_token: k.gateway.clone(),
        grabs: store.clone(),
        qbit: qbit.clone(),
        links: Links::open(&state.join("links.db"))?,
        privacy: PrivacyCache::default(),
    });
    let plex = Arc::new(PlexState {
        client: upstream_client(),
        base: a.plex_url.clone(),
        inject: Inject::Plex {
            token: k.plex.clone(),
        },
        rec: rec.clone(),
    });
    let arr = |base: &url::Url, service, api_key: &String| {
        passthrough_router(Passthrough {
            client: upstream_client(),
            base: base.clone(),
            inject: Inject::Arr {
                service,
                api_key: api_key.clone(),
            },
            rec: rec.clone(),
        })
    };
    let router = Router::new()
        .nest(
            "/sonarr",
            arr(&a.sonarr_url, record::Service::Sonarr, &k.sonarr),
        )
        .nest(
            "/radarr",
            arr(&a.radarr_url, record::Service::Radarr, &k.radarr),
        )
        .nest(
            "/seerr",
            arr(&a.seerr_url, record::Service::Seerr, &k.seerr),
        )
        .nest("/qbit", qbit_router(qbit))
        .nest("/prowlarr", prowlarr_router(prowlarr))
        .nest("/plex", plex_router(plex))
        .merge(crate::check::report::router(Ctx {
            store: store.clone(),
            started: Utc::now(),
            // A few poll periods, plus slack for the pass itself.
            stale_after: Duration::seconds(3 * a.poll_secs as i64 + 60),
        }))
        .layer(axum::middleware::from_fn_with_state(
            Arc::new(guard::Guard::new(
                k.gateway.clone(),
                real_keys.clone(),
                rec.clone(),
            )),
            guard::guard,
        ));
    let proxy = match (a.proxy_listen, &a.proxy_cert, &a.proxy_key) {
        (Some(at), Some(cert), Some(key)) => Some((
            at,
            Arc::new(proxy::Proxy {
                token: k.gateway.clone(),
                tls: proxy::tls(cert, key)?,
                client: upstream_client(),
                plex: Inject::PlexTv {
                    token: k.plex.clone(),
                },
                rec: rec.clone(),
                secrets: real_keys.clone(),
                upstream: None,
                allow: a.proxy_allow.clone(),
            }),
        )),
        _ => None,
    };
    let key = |v: String| Some(("X-Api-Key", v));
    let pollers = Pollers {
        sonarr: Http::new(&a.sonarr_url, key(k.sonarr)),
        radarr: Http::new(&a.radarr_url, key(k.radarr)),
        bazarr: Http::new(&a.bazarr_url, key(k.bazarr)),
        maintainerr: Http::new(&a.maintainerr_url, k.maintainerr.and_then(key)),
        seerr: Http::new(&a.seerr_url, key(k.seerr)),
        fs: Http::new(
            &a.fs_events_url,
            Some(("authorization", format!("Bearer {}", k.events))),
        ),
        scryer: Scryer::new(&a.scryer_url, &k.scryer)?,
        plex_roots: a.plex_root_map.clone(),
        bazarr_tz: a.bazarr_tz_secs,
        seerr_owner: a.seerr_owner,
        store,
        rec,
    };
    Ok(Gateway {
        router,
        pollers,
        proxy,
    })
}

pub async fn run(a: GatewayArgs) -> Result<()> {
    let Gateway {
        router,
        pollers,
        proxy,
    } = build(&a, Secrets::from_env()?)?;
    if let Some((at, p)) = proxy {
        let l = tokio::net::TcpListener::bind(at).await?;
        println!("egress proxy listening on {}", l.local_addr()?);
        tokio::spawn(proxy::serve(l, p));
    }
    let every = std::time::Duration::from_secs(a.poll_secs);
    tokio::spawn(async move {
        let mut t = tokio::time::interval(every);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            t.tick().await;
            pollers.poll_once(Utc::now()).await;
        }
    });
    let l = tokio::net::TcpListener::bind(a.listen).await?;
    println!("gateway listening on {}", l.local_addr()?);
    axum::serve(l, router)
        .with_graceful_shutdown(crate::shutdown())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode};
    use clap::Parser;
    use tower::ServiceExt;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const GW: &str = "GWTOKEN-0123456789";

    /// Every upstream credential distinct from the gateway token, so a swap shows.
    fn secrets() -> Secrets {
        Secrets::read(|k| {
            Some(match k {
                "SHADOW_GATEWAY_TOKEN" => GW.into(),
                k => format!("real-{k}"),
            })
        })
        .unwrap()
    }

    /// `urls` is every service's base URL (one mock serves them all).
    fn args(state: &std::path::Path, urls: &str) -> GatewayArgs {
        let mut v = vec![
            "scryer-shadow".to_string(),
            "gateway".into(),
            "--state".into(),
            state.display().to_string(),
            "--gateway-base".into(),
            "http://gw.test:8080".into(),
            "--listen".into(),
            "127.0.0.1:0".into(),
            "--plex-root-map".into(),
            "/data/tv=/shadow/media/tv".into(),
        ];
        for f in [
            "qbit",
            "prowlarr",
            "plex",
            "sonarr",
            "radarr",
            "bazarr",
            "maintainerr",
            "seerr",
            "scryer",
            "fs-events",
        ] {
            v.extend([format!("--{f}-url"), urls.into()]);
        }
        match crate::Cli::parse_from(v).cmd {
            crate::Cmd::Gateway(a) => a,
            _ => unreachable!(),
        }
    }

    /// A call carrying the gateway token as a bearer token.
    async fn call(app: &Router, m: Method, uri: &str) -> (StatusCode, String) {
        let (st, _, body) = send(
            app,
            m,
            uri,
            &[("authorization", &format!("Bearer {GW}"))],
            "",
        )
        .await;
        (st, body)
    }

    async fn send(
        app: &Router,
        m: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut b = Request::builder().method(m).uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let res = app
            .clone()
            .oneshot(b.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let (parts, body) = res.into_parts();
        let body = to_bytes(body, 1 << 20).await.unwrap();
        (
            parts.status,
            parts.headers,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    #[test]
    fn missing_secret_is_named_not_valued() {
        let e = Secrets::read(|k| (k != "SHADOW_SEERR_KEY").then(|| "hunter2".to_string()))
            .err()
            .unwrap();
        let m = format!("{e:#}");
        assert!(m.contains("SHADOW_SEERR_KEY") && !m.contains("hunter2"));
        // Maintainerr's key is optional.
        assert!(
            Secrets::read(|k| (k != "SHADOW_MAINTAINERR_KEY").then(|| "x".to_string())).is_ok()
        );
    }

    /// The three proxies are nested under their prefixes (the routers see the path without
    /// it), the report and healthz sit beside them, and a refused call is recorded.
    #[tokio::test]
    async fn routes_nest_proxies_and_serve_the_report() {
        let d = tempfile::tempdir().unwrap();
        // Nothing listens there: every answer below is local.
        let g = build(&args(d.path(), "http://127.0.0.1:9"), secrets()).unwrap();
        let app = g.router;

        assert_eq!(call(&app, Method::GET, "/healthz").await.1, "ok");
        let (st, _) = call(
            &app,
            Method::POST,
            "/plex/library/sections/1/refresh?path=/data/tv/x",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call(&app, Method::DELETE, "/prowlarr/api/v1/indexer/3").await;
        assert_eq!(st, StatusCode::OK);
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        let rows = rec.after(0, 10).unwrap();
        assert!(
            rows.iter()
                .any(|(_, r)| r.path == "/library/sections/1/refresh" && r.note == "plex_refresh"),
            "{rows:?}"
        );
        assert!(
            rows.iter().any(|(_, r)| r.path == "/api/v1/indexer/3"),
            "{rows:?}"
        );

        let (st, html) = call(&app, Method::GET, "/report").await;
        assert!(st.is_success() && html.contains("Shadow divergence report"));
        let (st, html) = call(&app, Method::GET, "/report/day/2026-12-05").await;
        assert!(st.is_success() && html.contains("<h2>Deletions"));
        assert_eq!(
            call(&app, Method::GET, "/report/day/nonsense").await.0,
            StatusCode::BAD_REQUEST
        );
    }

    /// One failing source (Seerr answers 500) is logged and skipped; the sources after it
    /// still run and move their cursors, the failed one does not.
    #[tokio::test]
    async fn a_failing_source_does_not_stop_the_pass() {
        let up = MockServer::start().await;
        let ok = |p: &str, body: serde_json::Value| {
            Mock::given(method("GET"))
                .and(path(p.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
        };
        for p in [
            "/api/v3/history/since",
            "/api/v3/series",
            "/api/v3/movie",
            "/api/collections",
        ] {
            ok(p, serde_json::json!([])).mount(&up).await;
        }
        // shadowfs answers only with the events token.
        Mock::given(method("GET"))
            .and(path("/events"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer real-SHADOW_EVENTS_TOKEN",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&up)
            .await;
        for p in ["/api/episodes/history", "/api/movies/history"] {
            ok(p, serde_json::json!({ "data": [] })).mount(&up).await;
        }
        Mock::given(method("GET"))
            .and(path("/api/v1/request"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&up)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
                { "data": { "auditLog": [], "titles": { "hasMore": false, "items": [] } } })))
            .mount(&up)
            .await;

        let d = tempfile::tempdir().unwrap();
        let g = build(&args(d.path(), &up.uri()), secrets()).unwrap();
        let now = Utc::now();
        g.pollers.poll_once(now).await;

        let st = &g.pollers.store;
        assert!(st.cursor("epoch").unwrap().is_some());
        for ok in [
            "sonarr_ok",
            "radarr_ok",
            "bazarr_ok",
            "maintainerr_ok",
            "scryer_audit",
            "fs_events",
            "gateway_records",
            "scryer_audit_ok",
            "fs_events_ok",
            "gateway_records_ok",
            "scryer_deletes_ok",
        ] {
            assert!(st.cursor(ok).unwrap().is_some(), "{ok}");
        }
        assert!(st.cursor("seerr_ok").unwrap().is_none());
    }

    /// SourceImport (bootstrap) reaches Sonarr/Radarr only through `/sonarr` and `/radarr`:
    /// its reads pass with the gateway's key (Scryer's own is dropped), and nothing else
    /// reaches the arr; a write is recorded and answered locally.
    #[tokio::test]
    async fn arr_import_reads_pass_with_injected_key_and_writes_stay_local() {
        use record::Service;
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/series"))
            .and(wiremock::matchers::header(
                "x-api-key",
                "real-SHADOW_SONARR_KEY",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v3/movie"))
            .and(wiremock::matchers::header(
                "x-api-key",
                "real-SHADOW_RADARR_KEY",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .named("anything else upstream")
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;

        let get = |uri: &str| {
            Request::builder()
                .uri(uri)
                .header("x-api-key", GW)
                .body(Body::empty())
                .unwrap()
        };
        let res = app
            .clone()
            .oneshot(get(&format!("/sonarr/api/v3/series?apikey={GW}")))
            .await;
        assert_eq!(res.unwrap().status(), StatusCode::OK);
        let res = app.clone().oneshot(get("/radarr/api/v3/movie")).await;
        assert_eq!(res.unwrap().status(), StatusCode::OK);
        for (m, uri) in [
            (Method::POST, "/sonarr/api/v3/command"),
            (Method::DELETE, "/radarr/api/v3/movie/3"),
            (Method::GET, "/sonarr/api/v3/release"),
        ] {
            assert_eq!(call(&app, m, uri).await.0, StatusCode::OK, "{uri}");
        }
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        let notes: Vec<_> = rec
            .after(0, 10)
            .unwrap()
            .into_iter()
            .map(|(_, r)| (r.service, r.path, r.note))
            .collect();
        assert_eq!(
            notes,
            [
                (Service::Sonarr, "/api/v3/command".into(), "refused".into()),
                (Service::Radarr, "/api/v3/movie/3".into(), "refused".into()),
                (Service::Sonarr, "/api/v3/release".into(), "refused".into()),
            ]
        );
    }

    /// Scryer's importSeerrRequests (P89) reaches Seerr only through `/seerr`: the request
    /// list passes with the gateway's key and its query, cut to the fields the import reads
    /// (no email, token or settings); anything else is recorded and answered locally.
    #[tokio::test]
    async fn seerr_request_list_passes_with_injected_key_cut_to_what_the_import_reads() {
        use record::Service;
        use serde_json::json;
        let user = json!({
            "id": 2, "email": "viewer@example.test", "username": "viewer",
            "plexId": 1234, "plexUsername": "viewer-plex", "jellyfinUserId": null,
            "jellyfinUsername": null, "plexToken": "plex-token-xyz",
            "jellyfinAuthToken": "jf-token-xyz", "password": "pw-hash-xyz",
            "settings": { "pushoverUserKey": "po-key-xyz", "telegramChatId": "tg-xyz" },
        });
        let page = |rest: serde_json::Value| {
            json!({
                "pageInfo": { "pages": 1, "pageSize": 100, "results": 1, "page": 1 },
                "results": [{
                    "id": 7, "status": 2, "type": "movie",
                    "createdAt": "2026-01-02T03:04:05.000Z",
                    "updatedAt": "2026-01-03T03:04:05.000Z",
                    "media": { "mediaType": "movie", "tmdbId": 603, "tvdbId": null,
                               "serviceUrl": "http://radarr.test/movie/603" },
                    "requestedBy": user, "modifiedBy": user, "rest": rest,
                }],
            })
        };
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/request"))
            .and(wiremock::matchers::query_param("take", "100"))
            .and(wiremock::matchers::query_param("skip", "0"))
            .and(wiremock::matchers::header(
                "x-api-key",
                "real-SHADOW_SEERR_KEY",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(page(json!(null))))
            .expect(1)
            .mount(&up)
            .await;
        // An answer echoing the real key in a field the cut keeps is stopped at the edge.
        let mut leaky = page(json!(null));
        leaky["results"][0]["requestedBy"]["plexUsername"] = json!("real-SHADOW_SEERR_KEY");
        Mock::given(method("GET"))
            .and(path("/api/v1/request"))
            .and(wiremock::matchers::query_param("skip", "100"))
            .respond_with(ResponseTemplate::new(200).set_body_json(leaky))
            .expect(1)
            .mount(&up)
            .await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .named("anything else upstream")
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;

        let (st, _, body) = send(
            &app,
            Method::GET,
            &format!("/seerr/api/v1/request?take=100&skip=0&apikey={GW}"),
            &[("x-api-key", GW)],
            "",
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let got: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            got,
            json!({
                "pageInfo": { "pages": 1, "pageSize": 100, "results": 1, "page": 1 },
                "results": [{
                    "id": 7, "status": 2, "type": "movie",
                    "createdAt": "2026-01-02T03:04:05.000Z",
                    "updatedAt": "2026-01-03T03:04:05.000Z",
                    "media": { "mediaType": "movie", "tmdbId": 603, "tvdbId": null },
                    "requestedBy": {
                        "id": 2, "plexId": 1234, "plexUsername": "viewer-plex",
                        "jellyfinUserId": null, "jellyfinUsername": null,
                    },
                }],
            })
        );
        for secret in ["example.test", "xyz", "radarr.test"] {
            assert!(!body.contains(secret), "{secret} passed: {body}");
        }
        let (st, _, _) = send(
            &app,
            Method::GET,
            "/seerr/api/v1/request?take=100&skip=100",
            &[("x-api-key", GW)],
            "",
        )
        .await;
        assert_eq!(st, StatusCode::BAD_GATEWAY);

        for (m, uri) in [
            (Method::POST, "/seerr/api/v1/request"),
            (Method::DELETE, "/seerr/api/v1/request/7"),
            (Method::GET, "/seerr/api/v1/settings/main"),
        ] {
            assert_eq!(call(&app, m, uri).await.0, StatusCode::OK, "{uri}");
        }
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        let notes: Vec<_> = rec
            .after(0, 10)
            .unwrap()
            .into_iter()
            .map(|(_, r)| (r.service, r.method, r.path, r.note))
            .collect();
        let row = |m: &str, p: &str, n: &str| (Service::Seerr, m.into(), p.into(), n.into());
        assert_eq!(
            notes,
            [
                row("GET", "/api/v1/request", "secret_leak"),
                row("POST", "/api/v1/request", "refused"),
                row("DELETE", "/api/v1/request/7", "refused"),
                row("GET", "/api/v1/settings/main", "refused"),
            ]
        );
        for r in up.received_requests().await.unwrap() {
            assert_eq!(r.method.as_str(), "GET");
            assert_eq!(r.headers.get_all("x-api-key").iter().count(), 1);
            assert!(!format!("{} {:?}", r.url, r.headers).contains(GW));
        }
    }

    /// Every route but `/healthz` wants the gateway token, in whatever form the upstream
    /// it stands in for takes its own key; the token is swapped for the real key and never
    /// stored in a record. qBittorrent: a login with the token as password gets a session.
    #[tokio::test]
    async fn every_route_wants_the_gateway_token() {
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&up)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=up")
                    .set_body_string("Ok."),
            )
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;
        let gets = [
            "/sonarr/api/v3/series",
            "/radarr/api/v3/movie",
            "/prowlarr/api/v1/system/status",
            "/plex/identity",
            "/seerr/api/v1/request",
            "/report",
            "/report/day/2026-12-05",
        ];
        for uri in gets {
            for h in [
                vec![],
                vec![("x-api-key", "wrong")],
                vec![("x-plex-token", "GWTOKEN-012345678")],
                vec![("authorization", "Bearer real-SHADOW_SONARR_KEY")],
            ] {
                let (st, _, _) = send(&app, Method::GET, uri, &h, "").await;
                assert_eq!(st, StatusCode::UNAUTHORIZED, "{uri} {h:?}");
            }
        }
        let (st, h, _) = send(&app, Method::GET, "/report", &[], "").await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        assert!(h["www-authenticate"].to_str().unwrap().starts_with("Basic"));
        // The upstream's own key forms.
        let basic = format!(
            "Basic {}",
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("shadow:{GW}")
            )
        );
        for (uri, h) in [
            ("/sonarr/api/v3/series", vec![("x-api-key", GW)]),
            (&*format!("/radarr/api/v3/movie?apikey={GW}"), vec![]),
            ("/prowlarr/api/v1/system/status", vec![("x-api-key", GW)]),
            ("/plex/identity", vec![("x-plex-token", GW)]),
            (
                "/seerr/api/v1/request?take=100&skip=0",
                vec![("x-api-key", GW)],
            ),
            (&*format!("/plex/identity?X-Plex-Token={GW}"), vec![]),
            ("/report", vec![("authorization", basic.as_str())]),
        ] {
            let (st, _, b) = send(&app, Method::GET, uri, &h, "").await;
            assert_eq!(st, StatusCode::OK, "{uri} {h:?}: {b}");
        }
        assert_eq!(
            send(&app, Method::GET, "/healthz", &[], "").await.0,
            StatusCode::OK
        );

        // qBittorrent: no session is 403 (its client logs in again on that).
        let info = "/qbit/api/v2/torrents/info";
        assert_eq!(
            send(&app, Method::GET, info, &[], "").await.0,
            StatusCode::FORBIDDEN
        );
        let form = [("content-type", "application/x-www-form-urlencoded")];
        let (st, h, b) = send(
            &app,
            Method::POST,
            "/qbit/api/v2/auth/login",
            &form,
            "username=x&password=nope",
        )
        .await;
        assert_eq!((st, b.as_str()), (StatusCode::OK, "Fails."));
        assert!(h.get("set-cookie").is_none());
        let login = format!("username=scryer&password={GW}");
        let (st, h, b) = send(&app, Method::POST, "/qbit/api/v2/auth/login", &form, &login).await;
        assert_eq!((st, b.as_str()), (StatusCode::OK, "Ok."));
        let sid = h["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        assert!(sid.starts_with("SID=") && !sid.contains(GW), "{sid}");
        let (st, _, _) = send(&app, Method::GET, info, &[("cookie", &sid)], "").await;
        assert_eq!(st, StatusCode::OK);
        let wrong = [("cookie", "SID=0123456789abcdef")];
        assert_eq!(
            send(&app, Method::GET, info, &wrong, "").await.0,
            StatusCode::FORBIDDEN
        );
        let bearer = format!("Bearer {GW}");
        let (st, _, _) = send(&app, Method::GET, info, &[("authorization", &bearer)], "").await;
        assert_eq!(st, StatusCode::OK);

        // A refused write with the token in its query is recorded without it.
        let uri = format!("/sonarr/api/v3/command?apikey={GW}&name=RescanSeries");
        assert_eq!(
            send(&app, Method::POST, &uri, &[], "").await.0,
            StatusCode::OK
        );
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        let rows = rec.after(0, 100).unwrap();
        assert!(
            rows.iter().any(|(_, r)| r.path == "/api/v3/command"),
            "{rows:?}"
        );
        for (_, r) in &rows {
            assert!(!r.query.contains(GW), "{r:?}");
        }
        // Upstream saw only the real keys, never the gateway token.
        for r in up.received_requests().await.unwrap() {
            let all = format!(
                "{} {:?} {}",
                r.url,
                r.headers,
                String::from_utf8_lossy(&r.body)
            );
            assert!(!all.contains(GW), "{all}");
        }
    }

    /// Credentials in proxied config answers are masked the way the arrs mask them (so
    /// Scryer's import reads "not returned"); other values pass unchanged.
    #[tokio::test]
    async fn proxied_config_bodies_are_redacted() {
        let up = MockServer::start().await;
        let ok = |p: &str, body: serde_json::Value| {
            Mock::given(method("GET"))
                .and(path(p.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
        };
        ok(
            "/api/v3/downloadclient/1",
            serde_json::json!({"id": 1, "fields": [
                {"name": "host", "value": "qbit.lan"},
                {"name": "password", "value": "hunter2", "privacy": "password"},
                {"name": "secretWord", "value": "abc"}]}),
        )
        .mount(&up)
        .await;
        ok(
            "/api/v1/indexer",
            serde_json::json!([{"id": 7, "name": "RuTracker", "privacy": "private", "fields": [
                {"name": "cookie", "value": "bb_session=xyz"},
                {"name": "apiKey", "value": "idxkey", "privacy": "apiKey"},
                {"name": "baseUrl", "value": "https://rutracker.test/"}]}]),
        )
        .mount(&up)
        .await;
        ok(
            "/api/v2/app/preferences",
            serde_json::json!({"save_path": "/downloads", "proxy_password": "pp", "web_ui_api_key": "qk"}),
        )
        .mount(&up)
        .await;
        Mock::given(method("POST"))
            .and(path("/api/v2/auth/login"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "SID=u")
                    .set_body_string("Ok."),
            )
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;
        let json = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();

        let mut seen = String::new();
        let (st, b) = call(&app, Method::GET, "/sonarr/api/v3/downloadclient/1").await;
        assert_eq!(st, StatusCode::OK, "{b}");
        seen += &b;
        let f = &json(&b)["fields"];
        assert_eq!(f[0]["value"], "qbit.lan");
        assert_eq!(f[1]["value"], "********");
        assert_eq!(f[2]["value"], "********");
        let (_, b) = call(&app, Method::GET, "/prowlarr/api/v1/indexer").await;
        seen += &b;
        let i = &json(&b)[0];
        assert_eq!(i["privacy"], "private");
        assert_eq!(i["fields"][0]["value"], "********");
        assert_eq!(i["fields"][1]["value"], "********");
        assert_eq!(i["fields"][2]["value"], "https://rutracker.test/");
        let (_, b) = call(&app, Method::GET, "/qbit/api/v2/app/preferences").await;
        seen += &b;
        let p = json(&b);
        assert_eq!(p["save_path"], "/shadow/torrent/downloads");
        assert_eq!(p["proxy_password"], "********");
        assert_eq!(p["web_ui_api_key"], "********");
        for secret in ["hunter2", "bb_session", "idxkey", "\"pp\"", "\"qk\""] {
            assert!(!seen.contains(secret), "{secret} in {seen}");
        }
    }

    /// An upstream answer that carries one of the gateway's real credentials anywhere is
    /// not passed on: 502, recorded.
    #[tokio::test]
    async fn an_answer_carrying_a_real_key_is_not_passed_on() {
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/system/status"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("{\"note\":\"real-SHADOW_SONARR_KEY\"}"),
            )
            .mount(&up)
            .await;
        Mock::given(method("GET"))
            .and(path("/identity"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("<MediaContainer token=\"real-SHADOW_PLEX_TOKEN\"/>"),
            )
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;
        for uri in ["/sonarr/api/v3/system/status", "/plex/identity"] {
            let (st, b) = call(&app, Method::GET, uri).await;
            assert_eq!(st, StatusCode::BAD_GATEWAY, "{uri}");
            assert!(!b.contains("real-SHADOW"), "{b}");
        }
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        let notes: Vec<_> = rec
            .after(0, 10)
            .unwrap()
            .into_iter()
            .map(|(_, r)| r.note)
            .collect();
        assert_eq!(notes, ["secret_leak", "secret_leak"]);
    }

    /// A request that authenticated by query parameter leaves no trace of the gateway
    /// token in its `secret_leak` record: the record keeps the stripped query.
    #[tokio::test]
    async fn a_leak_record_never_holds_the_query_token() {
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("{\"k\":\"real-SHADOW_RADARR_KEY\"}"),
            )
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;
        for uri in [
            format!("/radarr/api/v3/movie?apikey={GW}&page=1"),
            format!("/plex/identity?X-Plex-Token={GW}"),
        ] {
            let (st, _, _) = send(&app, Method::GET, &uri, &[], "").await;
            assert_eq!(st, StatusCode::BAD_GATEWAY, "{uri}");
        }
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        let rows = rec.after(0, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1.query, "page=1");
        for (_, r) in rows {
            assert_eq!(r.note, "secret_leak");
            assert!(!r.query.contains(GW), "{}", r.query);
        }
    }

    /// The Plex proxy passes only the reads Scryer makes (signals, playback probe,
    /// catalog scan, notification plugin); anything else is refused and recorded.
    #[tokio::test]
    async fn plex_passes_only_scryers_reads() {
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<MediaContainer/>"))
            .mount(&up)
            .await;
        let d = tempfile::tempdir().unwrap();
        let app = build(&args(d.path(), &up.uri()), secrets()).unwrap().router;
        let pass = [
            "/plex/identity",
            "/plex/library/sections",
            "/plex/library/sections/2/all?type=4",
            "/plex/library/sections/2/recentlyAdded",
            "/plex/library/metadata/12,13,14",
            "/plex/library/metadata/12/allLeaves",
            "/plex/status/sessions",
            "/plex/status/sessions/history/all?sort=viewedAt:desc",
        ];
        let refuse = [
            "/plex/accounts",
            "/plex/myplex/account",
            "/plex/library/metadata/12/children",
            "/plex/system/agents",
            "/plex/transcode/universal/start",
            "/plex/library/sections/2/all/x",
        ];
        for uri in pass {
            assert_eq!(
                call(&app, Method::GET, uri).await.0,
                StatusCode::OK,
                "{uri}"
            );
        }
        for uri in refuse {
            assert_eq!(
                call(&app, Method::GET, uri).await,
                (StatusCode::OK, String::new()),
                "{uri}"
            );
        }
        assert_eq!(up.received_requests().await.unwrap().len(), pass.len());
        let rec = Recorder::open(&d.path().join("records.db")).unwrap();
        assert_eq!(rec.after(0, 100).unwrap().len(), refuse.len());
    }

    /// A zero period would panic `tokio::time::interval` and silently end collection.
    #[test]
    fn zero_poll_secs_is_rejected() {
        let v = ["scryer-shadow", "gateway", "--poll-secs", "0"];
        assert!(crate::Cli::try_parse_from(v).is_err());
        // No default bind either: the manifest names the address.
        let mut no_listen = vec![
            "scryer-shadow".to_string(),
            "gateway".into(),
            "--state=/s".into(),
            "--gateway-base=http://g".into(),
        ];
        for f in [
            "qbit",
            "prowlarr",
            "plex",
            "sonarr",
            "radarr",
            "bazarr",
            "maintainerr",
            "seerr",
            "scryer",
            "fs-events",
        ] {
            no_listen.push(format!("--{f}-url=http://x.test"));
        }
        assert!(crate::Cli::try_parse_from(&no_listen).is_err());
        no_listen.push("--listen=0.0.0.0:8080".into());
        assert!(crate::Cli::try_parse_from(&no_listen).is_ok());
        // The egress proxy is off unless named, and never without its leaf.
        no_listen.push("--proxy-listen=0.0.0.0:3128".into());
        assert!(crate::Cli::try_parse_from(&no_listen).is_err());
        no_listen.extend([
            "--proxy-cert=/c/tls.crt".into(),
            "--proxy-key=/c/tls.key".into(),
        ]);
        assert!(crate::Cli::try_parse_from(&no_listen).is_ok());
        // The manifest's comma form, plus a repeat.
        no_listen.push("--proxy-allow=scryer.media,themoviedb.org".into());
        no_listen.push("--proxy-allow=tmdb.org".into());
        let crate::Cmd::Gateway(a) = crate::Cli::try_parse_from(&no_listen).unwrap().cmd else {
            unreachable!()
        };
        assert_eq!(
            a.proxy_allow,
            ["scryer.media", "themoviedb.org", "tmdb.org"]
        );
    }
}
