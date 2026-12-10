//! The egress proxy: Scryer's only way out to HTTPS (its NetworkPolicy allows DNS and the
//! gateway, nothing else). Scryer reaches it through `HTTPS_PROXY`, a CONNECT with the
//! gateway token as the basic password (`407` otherwise).
//!
//! - `plex.tv`, `discover.provider.plex.tv`, `rss.plex.tv` (exactly): TLS is terminated
//!   here with a leaf for those three names, signed by a CA only Scryer trusts. Scryer
//!   holds the gateway token as its Plex token; it is stripped, and the GETs Scryer needs
//!   go upstream with the real token (none for the public RSS feed): the watchlist,
//!   `users/account.json` (the list plugin's account check and media server signals'
//!   owner id), and `api/resources` (the Plex account link check; every server's
//!   `accessToken` masked). Everything else is recorded and answered here: other GETs
//!   `403` (`shared_servers` carries other users' tokens), writes `200` empty, the PIN
//!   link flow with the gateway token as `authToken` (the list account then holds the
//!   gateway token, never the real one).
//! - Any other `*.plex.tv`, `*.plex.direct`, an IP literal or a port other than 443:
//!   `403`, recorded (`Egress`).
//! - A name `--proxy-allow` lists (or one under it): resolved once, refused unless every
//!   address is public, then tunnelled to the vetted address (metadata relay, plugin CDN,
//!   images, subtitle providers). The gateway reaches the stack, so a name resolving to a
//!   private address must never pass.
//! - Any other name: `403`, recorded (`Egress`, `not_listed`), before any lookup. A public
//!   name for the stack itself (hairpin ingress, a tunnel's edge) would otherwise reach it
//!   from an in-cluster address, past the arrs' and qBittorrent's local-address bypasses.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use url::Url;

use super::allowlist::{
    Inject, PLEX_ACCOUNT, PLEX_RESOURCES, PLEX_WATCHLIST, Upstream, forward, plex_rss_feed,
};
use super::guard;
use super::record::{Recorded, Recorder, Service};
use crate::auth::token_eq;

/// The plex.tv hosts Scryer calls; TLS is terminated for these and only these.
pub const PLEX_HOSTS: [&str; 3] = ["plex.tv", "discover.provider.plex.tv", "rss.plex.tv"];

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Terminate(&'static str),
    Tunnel(String),
    Refuse(&'static str),
}

/// What a CONNECT `host:port` gets, before any lookup; `allow` is `--proxy-allow`.
pub fn classify(authority: &str, allow: &[String]) -> Target {
    let Some((host, port)) = authority.rsplit_once(':') else {
        return Target::Refuse("no_port");
    };
    if port != "443" {
        return Target::Refuse("port");
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
        return Target::Refuse("ip_literal");
    }
    if let Some(h) = PLEX_HOSTS.iter().find(|h| **h == host) {
        return Target::Terminate(h);
    }
    let under = |d: &str| host == d || host.ends_with(&format!(".{d}"));
    if under("plex.tv") || under("plex.direct") {
        return Target::Refuse("plex_host");
    }
    let name = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
    if host.is_empty() || !host.bytes().all(name) {
        return Target::Refuse("bad_host");
    }
    if !allow
        .iter()
        .any(|d| under(&d.trim_end_matches('.').to_ascii_lowercase()))
    {
        return Target::Refuse("not_listed");
    }
    Target::Tunnel(host)
}

fn global_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 192 && b == 0 && c == 0))
}

/// A public unicast address. IPv6: global unicast (2000::/3) only, without 6to4,
/// 2001::/23 (Teredo and other translations) and documentation; v4-mapped judged as v4.
pub fn global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => global_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return global_v4(v4);
            }
            let s = v6.segments();
            (s[0] & 0xe000) == 0x2000
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0x0db8))
        }
    }
}

/// The leaf for `PLEX_HOSTS` (PEM), HTTP/1.1 only.
pub fn tls(cert: &Path, key: &Path) -> Result<TlsAcceptor> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(|i| i.collect::<Result<Vec<_>, _>>())
        .with_context(|| format!("proxy cert {}", cert.display()))?;
    let key = PrivateKeyDer::from_pem_file(key)
        .with_context(|| format!("proxy key {}", key.display()))?;
    // ring, the provider reqwest uses here (aws-lc-rs would add a C toolchain); its
    // deprecation is about post-quantum key exchange, which the clients here do not offer.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut c = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(c)))
}

pub struct Proxy {
    /// What the CONNECT must carry (`SHADOW_GATEWAY_TOKEN`); also the PIN flow's token.
    pub token: String,
    pub tls: TlsAcceptor,
    pub client: Upstream,
    /// `Inject::PlexTv` with the real Plex token.
    pub plex: Inject,
    pub rec: Arc<Recorder>,
    /// The real keys no answer may carry.
    pub secrets: Vec<String>,
    /// Tests: every terminated host's upstream (else `https://<host>`).
    pub upstream: Option<Url>,
    /// `--proxy-allow`: the only names tunnelled.
    pub allow: Vec<String>,
}

const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

impl Proxy {
    fn record(&self, service: Service, method: &str, path: &str, query: &str, note: &str) {
        let r = Recorded {
            at: chrono::Utc::now(),
            service,
            method: method.into(),
            path: path.into(),
            query: query.into(),
            body_sha1: None,
            note: note.into(),
        };
        if let Err(e) = self.rec.record(&r) {
            eprintln!("proxy: record: {e}");
        }
    }

    fn authorized(&self, headers: &[httparse::Header]) -> bool {
        headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("proxy-authorization"))
            .filter_map(|h| std::str::from_utf8(h.value).ok())
            .filter_map(|v| v.strip_prefix("Basic "))
            .filter_map(|b| {
                base64::engine::general_purpose::STANDARD
                    .decode(b.trim())
                    .ok()
            })
            .filter_map(|b| String::from_utf8(b).ok())
            .any(|up| {
                up.split_once(':')
                    .is_some_and(|(_, pw)| token_eq(pw, &self.token))
            })
    }

    /// One request on a terminated plex.tv connection; `host` from the CONNECT, never
    /// from the request.
    async fn handle(&self, host: &'static str, req: Request) -> Response {
        let req = guard::stripped(req);
        let m = req.method().clone();
        let path = req.uri().path().to_string();
        let query = req.uri().query().unwrap_or("").to_string();
        let at = format!("{host}{path}");
        let read = m == Method::GET
            && match host {
                "discover.provider.plex.tv" => path == PLEX_WATCHLIST,
                "plex.tv" => path == PLEX_ACCOUNT || path == PLEX_RESOURCES,
                _ => plex_rss_feed(&path),
            };
        if !read {
            let pin = host == "plex.tv"
                && ((m == Method::POST && path == "/api/v2/pins")
                    || (m == Method::GET && pin_id(&path).is_some()));
            let note = match (pin, m == Method::GET) {
                (true, _) => "plex_pin",
                (false, true) => "refused",
                (false, false) => "write",
            };
            self.record(Service::PlexTv, m.as_str(), &at, &query, note);
            return match note {
                "plex_pin" => self.pin(&path, &query),
                "refused" => StatusCode::FORBIDDEN.into_response(),
                _ => StatusCode::OK.into_response(),
            };
        }
        let rss = Inject::PlexTv {
            token: String::new(),
        };
        let inject = if host == "rss.plex.tv" {
            &rss
        } else {
            &self.plex
        };
        let base = match &self.upstream {
            Some(u) => u.clone(),
            None => Url::parse(&format!("https://{host}")).expect("a plex host is a URL"),
        };
        let res = forward(&self.client, &base, inject, &self.rec, req).await;
        let (secrets, rec) = (&self.secrets, &self.rec);
        guard::checked(
            secrets,
            rec,
            Some(Service::PlexTv),
            m.as_str(),
            &at,
            &query,
            res,
        )
        .await
    }

    /// plex.tv's PIN link, answered here: the PIN is "approved" at once with the gateway
    /// token, which is all the list account then holds.
    fn pin(&self, path: &str, query: &str) -> Response {
        let Some(id) = pin_id(path) else {
            let pin = serde_json::json!({"id": 1, "code": "scryer-shadow", "expiresIn": 600});
            return (StatusCode::CREATED, Json(pin)).into_response();
        };
        let code = url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        Json(serde_json::json!({
            "id": id, "code": code, "expiresIn": 600, "authToken": self.token,
        }))
        .into_response()
    }
}

/// `/api/v2/pins/{id}` with a non-zero id.
fn pin_id(path: &str) -> Option<u64> {
    let id = path.strip_prefix("/api/v2/pins/")?;
    id.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| id.parse().ok())
        .flatten()
        .filter(|i| *i != 0)
}

/// The CONNECT head, up to its blank line (the client sends nothing more before the 200).
async fn read_head(s: &mut TcpStream) -> Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.ends_with(b"\r\n\r\n") {
        let n = s.read(&mut buf).await?;
        if n == 0 || head.len() + n > 8 << 10 {
            bail!("no request head");
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(head)
}

async fn reply(s: &mut TcpStream, status: &str) -> Result<()> {
    let r = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    s.write_all(r.as_bytes()).await?;
    Ok(())
}

async fn conn(p: Arc<Proxy>, mut s: TcpStream) -> Result<()> {
    let head = tokio::time::timeout(Duration::from_secs(10), read_head(&mut s)).await??;
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut headers);
    if !matches!(req.parse(&head), Ok(httparse::Status::Complete(n)) if n == head.len()) {
        return reply(&mut s, "400 Bad Request").await;
    }
    if req.method != Some("CONNECT") {
        return reply(&mut s, "405 Method Not Allowed").await;
    }
    if !p.authorized(req.headers) {
        let status = "407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"scryer-shadow\"";
        return reply(&mut s, status).await;
    }
    let authority = req.path.unwrap_or("").to_string();
    let refuse = |why: &str| p.record(Service::Egress, "CONNECT", &authority, "", why);
    match classify(&authority, &p.allow) {
        Target::Refuse(why) => {
            refuse(why);
            reply(&mut s, "403 Forbidden").await
        }
        Target::Tunnel(host) => {
            let addrs: Vec<SocketAddr> = match tokio::net::lookup_host((host.as_str(), 443)).await {
                Ok(a) => a.collect(),
                Err(_) => vec![],
            };
            if addrs.is_empty() || !addrs.iter().all(|a| global(a.ip())) {
                refuse("not_public");
                return reply(&mut s, "403 Forbidden").await;
            }
            let dial = TcpStream::connect(addrs[0]);
            let Ok(Ok(mut up)) = tokio::time::timeout(Duration::from_secs(10), dial).await else {
                return reply(&mut s, "502 Bad Gateway").await;
            };
            s.write_all(ESTABLISHED).await?;
            tokio::io::copy_bidirectional(&mut s, &mut up).await?;
            Ok(())
        }
        Target::Terminate(host) => {
            s.write_all(ESTABLISHED).await?;
            let tls = p.tls.accept(s).await?;
            let svc =
                hyper::service::service_fn(move |r: hyper::Request<hyper::body::Incoming>| {
                    let p = p.clone();
                    async move { Ok::<_, Infallible>(p.handle(host, r.map(Body::new)).await) }
                });
            hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(tls), svc)
                .await?;
            Ok(())
        }
    }
}

pub async fn serve(l: TcpListener, p: Arc<Proxy>) {
    loop {
        match l.accept().await {
            Ok((s, _)) => {
                let p = p.clone();
                tokio::spawn(async move {
                    if let Err(e) = conn(p, s).await {
                        eprintln!("proxy: {e:#}");
                    }
                });
            }
            Err(e) => {
                eprintln!("proxy: accept: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const GW: &str = "GWTOKEN-proxy-0123";
    const REAL: &str = "REAL-PLEX-TOKEN-0123";

    #[test]
    fn classify_table() {
        use Target::*;
        for (a, want) in [
            ("plex.tv:443", Terminate("plex.tv")),
            ("PLEX.TV.:443", Terminate("plex.tv")),
            (
                "discover.provider.plex.tv:443",
                Terminate("discover.provider.plex.tv"),
            ),
            ("rss.plex.tv:443", Terminate("rss.plex.tv")),
            ("app.plex.tv:443", Refuse("plex_host")),
            ("x.plex.direct:443", Refuse("plex_host")),
            ("10-0-0-5.abc.plex.direct:443", Refuse("plex_host")),
            ("plex.tv:8989", Refuse("port")),
            ("plex.tv", Refuse("no_port")),
            ("127.0.0.1:443", Refuse("ip_literal")),
            ("[::ffff:10.0.0.1]:443", Refuse("ip_literal")),
            (
                "api.themoviedb.org:443",
                Tunnel("api.themoviedb.org".into()),
            ),
            (
                "Media.ThemovieDB.org:443",
                Tunnel("media.themoviedb.org".into()),
            ),
            ("themoviedb.org:443", Tunnel("themoviedb.org".into())),
            // Only listed names, on a label boundary: the stack's own public names never.
            ("Sonarr:443", Refuse("not_listed")),
            ("qbit.home.example:443", Refuse("not_listed")),
            ("evilthemoviedb.org:443", Refuse("not_listed")),
            ("themoviedb.org.evil.test:443", Refuse("not_listed")),
            ("a b:443", Refuse("bad_host")),
        ] {
            assert_eq!(classify(a, &["themoviedb.org".into()]), want, "{a}");
        }
    }

    #[test]
    fn only_public_addresses_are_dialled() {
        for (ip, want) in [
            ("8.8.8.8", true),
            ("10.0.0.1", false),
            ("172.16.0.1", false),
            ("192.168.1.10", false),
            ("100.64.0.1", false),
            ("169.254.169.254", false),
            ("127.0.0.1", false),
            ("0.0.0.0", false),
            ("::ffff:10.0.0.1", false),
            ("::ffff:8.8.8.8", true),
            ("::1", false),
            ("fd00::1", false),
            ("fe80::1", false),
            ("64:ff9b::a00:1", false),
            ("2002:a00:1::", false),
            ("2001::1", false),
            ("2606:4700::1111", true),
        ] {
            assert_eq!(global(ip.parse().unwrap()), want, "{ip}");
        }
    }

    /// The runbook's commands: a CA, and a leaf for the three Plex names it signs.
    fn certs(d: &Path) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let run = |args: &[&str]| {
            let ok = Command::new("openssl")
                .args(args)
                .current_dir(d)
                .output()
                .unwrap();
            assert!(
                ok.status.success(),
                "{}",
                String::from_utf8_lossy(&ok.stderr)
            );
        };
        let ec = [
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
        ];
        run(&[
            &["req", "-x509"][..],
            &ec,
            &[
                "-keyout",
                "ca.key",
                "-out",
                "ca.crt",
                "-days",
                "3650",
                "-subj",
                "/CN=scryer-shadow egress CA",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign,cRLSign",
            ],
        ]
        .concat());
        run(&[
            &["req"][..],
            &ec,
            &[
                "-keyout",
                "tls.key",
                "-out",
                "tls.csr",
                "-subj",
                "/CN=plex.tv",
            ],
        ]
        .concat());
        std::fs::write(
            d.join("leaf.ext"),
            "subjectAltName=DNS:plex.tv,DNS:discover.provider.plex.tv,DNS:rss.plex.tv\n\
             basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n",
        )
        .unwrap();
        run(&[
            "x509",
            "-req",
            "-in",
            "tls.csr",
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "825",
            "-out",
            "tls.crt",
            "-extfile",
            "leaf.ext",
        ]);
        (d.join("ca.crt"), d.join("tls.crt"), d.join("tls.key"))
    }

    struct Fx {
        _dir: tempfile::TempDir,
        addr: SocketAddr,
        up: MockServer,
        rec: Arc<Recorder>,
        ca: Vec<u8>,
    }

    async fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let (ca, cert, key) = certs(dir.path());
        let up = MockServer::start().await;
        let rec = Arc::new(Recorder::open(&dir.path().join("records.db")).unwrap());
        let p = Arc::new(Proxy {
            token: GW.into(),
            tls: tls(&cert, &key).unwrap(),
            client: super::super::allowlist::upstream_client(),
            plex: Inject::PlexTv { token: REAL.into() },
            rec: rec.clone(),
            secrets: vec![REAL.into()],
            upstream: Some(Url::parse(&up.uri()).unwrap()),
            allow: vec!["localhost".into()],
        });
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, p));
        let ca = std::fs::read(ca).unwrap();
        Fx {
            _dir: dir,
            addr,
            up,
            rec,
            ca,
        }
    }

    impl Fx {
        /// What Scryer is: a client with `HTTPS_PROXY=http://scryer:<token>@gateway` and the
        /// CA in its trust store.
        fn client(&self, pass: &str) -> reqwest::Client {
            let proxy = format!("http://scryer:{pass}@{}", self.addr);
            reqwest::Client::builder()
                .proxy(reqwest::Proxy::https(proxy).unwrap())
                .add_root_certificate(reqwest::Certificate::from_pem(&self.ca).unwrap())
                .build()
                .unwrap()
        }
        async fn raw(&self, head: &str) -> String {
            let mut s = TcpStream::connect(self.addr).await.unwrap();
            s.write_all(head.as_bytes()).await.unwrap();
            let mut out = vec![0u8; 512];
            let n = s.read(&mut out).await.unwrap();
            String::from_utf8_lossy(&out[..n]).into_owned()
        }
        fn notes(&self) -> Vec<(Service, String, String)> {
            let rows = self.rec.after(0, 100).unwrap().into_iter();
            rows.map(|(_, r)| (r.service, r.path, r.note)).collect()
        }
    }

    /// The reads pass with the real token swapped in and credentials masked on the way
    /// back; the RSS feed gets no token; everything else is answered here.
    #[tokio::test]
    async fn plex_tv_through_the_proxy() {
        let f = fx().await;
        Mock::given(method("GET"))
            .and(path(PLEX_ACCOUNT))
            .and(header("x-plex-token", REAL))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"user": {"id": 7, "authToken": REAL, "username": "me"}}),
            ))
            .expect(1)
            .mount(&f.up)
            .await;
        Mock::given(method("GET"))
            .and(path(PLEX_WATCHLIST))
            .and(header("x-plex-token", REAL))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(format!("<x note=\"{REAL}\"/>")),
            )
            .expect(1)
            .mount(&f.up)
            .await;
        Mock::given(method("GET"))
            .and(path("/feed-123"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<rss/>"))
            .expect(1)
            .mount(&f.up)
            .await;
        let c = f.client(GW);
        let r = c
            .get("https://plex.tv/users/account.json")
            .header("x-plex-token", GW)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let body = r.text().await.unwrap();
        assert!(!body.contains(REAL) && !body.contains(GW), "{body}");
        assert!(body.contains("\"authToken\":\"********\""), "{body}");
        // An answer still carrying the real token does not leave.
        let r = c
            .get(format!(
                "https://discover.provider.plex.tv{PLEX_WATCHLIST}?X-Plex-Token={GW}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 502);
        assert!(!r.text().await.unwrap().contains(REAL));
        let r = c.get("https://rss.plex.tv/feed-123").send().await.unwrap();
        assert_eq!(
            (r.status().as_u16(), r.text().await.unwrap()),
            (200, "<rss/>".into())
        );
        // Refused GETs and writes never reach upstream.
        let r = c
            .get("https://plex.tv/api/servers/m1/shared_servers")
            .header("x-plex-token", GW)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        let r = c
            .post(format!("https://discover.provider.plex.tv{PLEX_WATCHLIST}"))
            .body("x")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        // The PIN link: approved at once with the gateway token.
        let r = c
            .post("https://plex.tv/api/v2/pins")
            .body("strong=true")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
        let pin: serde_json::Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
        let (id, code) = (
            pin["id"].as_u64().unwrap(),
            pin["code"].as_str().unwrap().to_string(),
        );
        assert!(id != 0 && pin["expiresIn"].as_u64().unwrap() > 0);
        let r = c
            .get(format!("https://plex.tv/api/v2/pins/{id}?code={code}"))
            .send()
            .await
            .unwrap();
        let polled: serde_json::Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
        assert_eq!(
            (polled["id"].as_u64(), polled["code"].as_str()),
            (Some(id), Some(&*code))
        );
        assert_eq!(polled["authToken"], GW);

        let got = f.up.received_requests().await.unwrap();
        assert_eq!(got.len(), 3, "only the three reads went upstream");
        for r in &got {
            let tok = r
                .headers
                .get("x-plex-token")
                .map(|v| v.to_str().unwrap().to_string());
            let want = (r.url.path() != "/feed-123").then(|| REAL.to_string());
            assert_eq!(tok, want, "{}", r.url);
            assert!(!r.url.as_str().contains(GW), "{}", r.url);
        }
        let notes = f.notes();
        let want = [
            (
                "discover.provider.plex.tv/library/sections/watchlist/all",
                "secret_leak",
            ),
            ("plex.tv/api/servers/m1/shared_servers", "refused"),
            (
                "discover.provider.plex.tv/library/sections/watchlist/all",
                "write",
            ),
            ("plex.tv/api/v2/pins", "plex_pin"),
            (&*format!("plex.tv/api/v2/pins/{id}"), "plex_pin"),
        ];
        assert_eq!(notes.len(), want.len(), "{notes:?}");
        for ((s, p, n), (wp, wn)) in notes.iter().zip(want) {
            assert_eq!((*s, p.as_str(), n.as_str()), (Service::PlexTv, wp, wn));
        }
    }

    /// The account link check's server list: read with the real token, every server's
    /// `accessToken` (the owner's, which plex.tv sets to the account token, and other
    /// servers') masked as XML; what is not XML is not passed on; writes and other hosts
    /// never reach upstream.
    #[tokio::test]
    async fn plex_tv_resources_pass_with_tokens_masked() {
        const OTHER: &str = "OTHER-SERVER-TOKEN-4567";
        let f = fx().await;
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<MediaContainer size="2">
  <Device name="Home &amp; Co" product="Plex Media Server" provides="server" clientIdentifier="m1" owned="1" accessToken="{REAL}">
    <Connection protocol="https" address="192.0.2.5" port="32400" uri="https://192-0-2-5.x.plex.direct:32400" local="1"/>
  </Device>
  <!-- {OTHER} -->
  <Device name="Shared" provides="server" clientIdentifier="m2" owned="0" accessToken='{OTHER}'/>
</MediaContainer>"#
        );
        Mock::given(method("GET"))
            .and(path(PLEX_RESOURCES))
            .and(header("x-plex-token", REAL))
            .and(header("accept", "application/xml"))
            .respond_with(ResponseTemplate::new(200).set_body_string(xml))
            .up_to_n_times(1)
            .mount(&f.up)
            .await;
        Mock::given(method("GET"))
            .and(path(PLEX_RESOURCES))
            .respond_with(ResponseTemplate::new(200).set_body_string("not xml"))
            .mount(&f.up)
            .await;
        let c = f.client(GW);
        let get = |accept: &'static str| {
            c.get("https://plex.tv/api/resources?includeHttps=1")
                .header("x-plex-token", GW)
                .header("accept", accept)
                .send()
        };
        // Asked for as JSON, still read as XML: the mask works on XML only.
        let r = get("application/json").await.unwrap();
        assert_eq!(r.status(), 200);
        let body = r.text().await.unwrap();
        for gone in [REAL, OTHER, GW] {
            assert!(!body.contains(gone), "{body}");
        }
        assert_eq!(
            body.matches("accessToken=\"********\"").count(),
            2,
            "{body}"
        );
        for kept in [
            "clientIdentifier=\"m1\"",
            "clientIdentifier=\"m2\"",
            "name=\"Home &amp; Co\"",
            "provides=\"server\"",
            "uri=\"https://192-0-2-5.x.plex.direct:32400\"",
        ] {
            assert!(body.contains(kept), "{kept}: {body}");
        }
        let r = get("application/xml").await.unwrap();
        assert_eq!(r.status(), 502);
        let r = c
            .post("https://plex.tv/api/resources")
            .body("x")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let r = c
            .get("https://discover.provider.plex.tv/api/resources")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);

        let got = f.up.received_requests().await.unwrap();
        assert_eq!(got.len(), 2, "only the two GETs on plex.tv went upstream");
        assert!(got.iter().all(|r| r.method.as_str() == "GET"));
        let notes = f.notes();
        let want = [
            ("plex.tv/api/resources", "write"),
            ("discover.provider.plex.tv/api/resources", "refused"),
        ];
        assert_eq!(notes.len(), want.len(), "{notes:?}");
        for ((s, p, n), (wp, wn)) in notes.iter().zip(want) {
            assert_eq!((*s, p.as_str(), n.as_str()), (Service::PlexTv, wp, wn));
        }
    }

    /// No token, no tunnel; private, loopback and non-443 targets are refused before any
    /// byte reaches them.
    #[tokio::test]
    async fn connect_needs_the_token_and_a_public_target() {
        let f = fx().await;
        let up = f.up.address().port();
        let no_auth = f
            .raw("CONNECT plex.tv:443 HTTP/1.1\r\nHost: plex.tv:443\r\n\r\n")
            .await;
        assert!(no_auth.starts_with("HTTP/1.1 407"), "{no_auth}");
        let wrong = base64::engine::general_purpose::STANDARD.encode("scryer:nope");
        let bad = f
            .raw(&format!(
                "CONNECT plex.tv:443 HTTP/1.1\r\nProxy-Authorization: Basic {wrong}\r\n\r\n"
            ))
            .await;
        assert!(bad.starts_with("HTTP/1.1 407"), "{bad}");
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("scryer:{GW}"));
        for target in [
            format!("127.0.0.1:{up}"),
            "127.0.0.1:443".into(),
            "localhost:443".into(),
            "x.plex.direct:443".into(),
            "unlisted.invalid:443".into(),
        ] {
            let got = f
                .raw(&format!(
                    "CONNECT {target} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
                ))
                .await;
            assert!(got.starts_with("HTTP/1.1 403"), "{target}: {got}");
        }
        let plain = f
            .raw(&format!("GET http://127.0.0.1:{up}/ HTTP/1.1\r\n\r\n"))
            .await;
        assert!(plain.starts_with("HTTP/1.1 405"), "{plain}");
        assert!(f.up.received_requests().await.unwrap().is_empty());
        let notes: Vec<_> = f.notes().into_iter().map(|(s, _, n)| (s, n)).collect();
        assert_eq!(
            notes,
            [
                (Service::Egress, "port".to_string()),
                (Service::Egress, "ip_literal".into()),
                (Service::Egress, "not_public".into()),
                (Service::Egress, "plex_host".into()),
                (Service::Egress, "not_listed".into()),
            ]
        );
    }
}
