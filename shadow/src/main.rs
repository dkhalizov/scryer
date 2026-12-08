mod auth;
mod check;
// The fs model is used whole only by the Linux FUSE adapter.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod fs;
mod gateway;
#[allow(dead_code)] // consumed by the fs/gateway tasks
mod journal;

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use url::Url;

#[derive(Parser)]
#[command(name = "scryer-shadow", about = "Shadow deploy tooling (P68)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once at startup
enum Cmd {
    /// shadowfs sidecar (copy-on-write view over the read-only library)
    Fs(FsArgs),
    /// recording gateway, collectors and report
    Gateway(GatewayArgs),
}

/// The merged tree keeps the arrs' layout: library roots at `<mount>/media/<name>`,
/// downloads at `<mount>/torrent/downloads`, all one device.
#[derive(clap::Args)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct FsArgs {
    /// Where the merged tree is mounted.
    #[arg(long)]
    mount: PathBuf,
    /// Library root `<name>=<lower dir>`, pinned at first start; repeatable.
    #[arg(long = "library", value_parser = parse_library, required = true)]
    library: Vec<(String, PathBuf)>,
    /// Downloads lower dir, shown live.
    #[arg(long)]
    downloads: PathBuf,
    /// Journal and scratch (local disk, outside every lower).
    #[arg(long)]
    state: PathBuf,
    #[arg(long, default_value_t = 40 << 30)]
    scratch_cap_bytes: u64,
    /// A lower file opened for writing is copied up only up to this size (else EROFS).
    #[arg(long, default_value_t = 64 << 20)]
    copyup_limit_bytes: u64,
    /// Events endpoint (`GET /events?after=&limit=` with `Authorization: Bearer
    /// $SHADOW_EVENTS_TOKEN`, `GET /healthz`). No default: the pod IP, never all interfaces.
    #[arg(long)]
    listen: SocketAddr,
}

/// The gateway's flags; credentials come from `SHADOW_*` environment variables only.
#[derive(clap::Args)]
pub struct GatewayArgs {
    /// No default: the manifest names it. Every route but `/healthz` wants
    /// `$SHADOW_GATEWAY_TOKEN` (see `gateway::guard`).
    #[arg(long)]
    listen: SocketAddr,
    /// Scryer's egress proxy (`HTTPS_PROXY`; CONNECT with `$SHADOW_GATEWAY_TOKEN` as the
    /// basic password; see `gateway::proxy`). Off when absent.
    #[arg(long, requires_all = ["proxy_cert", "proxy_key"])]
    proxy_listen: Option<SocketAddr>,
    /// PEM leaf for plex.tv, discover.provider.plex.tv and rss.plex.tv, signed by the CA
    /// only Scryer trusts.
    #[arg(long)]
    proxy_cert: Option<PathBuf>,
    #[arg(long)]
    proxy_key: Option<PathBuf>,
    /// Names the egress proxy tunnels to, each also covering its subdomains (comma
    /// separated or repeated). Anything else is refused and recorded (`egress
    /// not_listed`); none listed, nothing is tunnelled.
    #[arg(long, value_delimiter = ',')]
    proxy_allow: Vec<String>,
    /// Databases (actions, recordings, qBittorrent view, links); a PVC.
    #[arg(long)]
    state: PathBuf,
    /// Where Scryer reaches the gateway (Prowlarr links are rewritten to it).
    #[arg(long)]
    gateway_base: Url,
    #[arg(long)]
    qbit_url: Url,
    #[arg(long)]
    prowlarr_url: Url,
    #[arg(long)]
    plex_url: Url,
    #[arg(long)]
    sonarr_url: Url,
    #[arg(long)]
    radarr_url: Url,
    #[arg(long)]
    bazarr_url: Url,
    #[arg(long)]
    maintainerr_url: Url,
    #[arg(long)]
    seerr_url: Url,
    /// The shadow Scryer (GraphQL, read-only queries).
    #[arg(long)]
    scryer_url: Url,
    /// shadowfs `/events` (`fs --listen`).
    #[arg(long)]
    fs_events_url: Url,
    /// `<plex root>=<library root>`, e.g. `/data/tv=/shadow/media/tv`; repeatable.
    #[arg(long, value_parser = parse_root_map)]
    plex_root_map: Vec<(String, String)>,
    /// The real qBittorrent's downloads dir, shown to Scryer under `--shadow-downloads`.
    #[arg(long, default_value = "/downloads")]
    qbit_downloads: String,
    #[arg(long, default_value = "/shadow/torrent/downloads")]
    shadow_downloads: String,
    /// East offset in seconds of Bazarr's container TZ (its history has no zone).
    #[arg(long, default_value_t = 0)]
    bazarr_tz_secs: i32,
    /// Seerr user id of the owner (only their watchlist feeds the shadow).
    #[arg(long, default_value_t = check::stack::DEFAULT_SEERR_OWNER)]
    seerr_owner: u64,
    /// Seconds between poll passes (a zero period would panic the poll loop).
    #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u64).range(1..))]
    poll_secs: u64,
}

fn parse_root_map(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((a, b)) if a.starts_with('/') && b.starts_with('/') => Ok((a.into(), b.into())),
        _ => Err(format!("expected <plex root>=<library root>, got {s:?}")),
    }
}

fn parse_library(s: &str) -> Result<(String, PathBuf), String> {
    match s.split_once('=') {
        Some((n, p)) if !n.is_empty() && !n.contains('/') && !p.is_empty() => {
            Ok((n.to_string(), p.into()))
        }
        _ => Err(format!("expected <name>=<dir>, got {s:?}")),
    }
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Fs(a) => run_fs(a),
        Cmd::Gateway(a) => tokio::runtime::Runtime::new()?.block_on(gateway::run(a)),
    }
}

#[cfg(target_os = "linux")]
fn run_fs(a: FsArgs) -> anyhow::Result<()> {
    use crate::fs::tree::{Roots, Tree, ensure_outside_lowers};
    use crate::journal::Journal;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Before the mount: a missing token must not leave a mounted, unreadable journal.
    let token = crate::auth::env_token("SHADOW_EVENTS_TOKEN")?;
    let roots = Roots {
        library: a
            .library
            .iter()
            .map(|(n, l)| (format!("/media/{n}"), l.clone()))
            .collect(),
        downloads: ("/torrent/downloads".into(), a.downloads.clone()),
    };
    ensure_outside_lowers(&a.state, &roots)?;
    std::fs::create_dir_all(&a.state)?;
    let db = a.state.join("journal.db");
    let mut tree = Tree::open(
        Journal::open(&db)?,
        roots,
        a.state.join("scratch"),
        a.scratch_cap_bytes,
        a.copyup_limit_bytes,
    )?;
    eprintln!("shadowfs: pinned {} library entries", tree.pin_library()?);
    // Second connection on the same WAL database: the tree keeps its own.
    let events = Arc::new(Journal::open(&db)?);
    let (session, ended) = crate::fs::fuse::mount(tree, a.downloads, &a.mount)?;
    eprintln!("shadowfs: mounted at {}", a.mount.display());
    // A session that ends on its own (outside unmount, handler panic) ends the
    // process, so the pod restarts rather than serve a healthy /healthz over a dead mount.
    let lost = Arc::new(AtomicBool::new(false));
    let stop = {
        let lost = lost.clone();
        async move {
            tokio::select! {
                _ = shutdown() => {}
                _ = ended => lost.store(true, Ordering::SeqCst),
            }
        }
    };
    tokio::runtime::Runtime::new()?
        .block_on(crate::fs::events_http::serve(a.listen, events, token, stop))?;
    if lost.load(Ordering::SeqCst) {
        anyhow::bail!("shadowfs: the FUSE session ended");
    }
    session.umount_and_join()?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn run_fs(_: FsArgs) -> anyhow::Result<()> {
    anyhow::bail!("shadowfs needs Linux (FUSE)")
}

#[cfg(unix)]
async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No listener has a default bind: the manifest names the address.
    #[test]
    fn listen_is_required() {
        let fs = [
            "scryer-shadow",
            "fs",
            "--mount=/m",
            "--library=tv=/l",
            "--downloads=/d",
            "--state=/s",
        ];
        assert!(Cli::try_parse_from(fs).is_err());
        assert!(Cli::try_parse_from(fs.iter().chain(&["--listen=10.0.0.5:7070"])).is_ok());
    }
}
