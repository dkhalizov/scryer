//! Parity net, torrent area, tracked-download side (notes/11-parity-net-design.md,
//! parity/README.md).
//!
//! Suites (prefix `scryer-application::parity_torrent::`):
//! - `son_failed_check`: Sonarr FailedDownloadService.ProcessFixture
//!   (SON-TORRENT-0100..0102), in parity_torrent/torrent_tracked.rs.
//! - `son_failed_process` (SON-TORRENT-0098, 0099), `torrent_failed_redownload`
//!   (SON-TORRENT-5004, RAD-TORRENT-5004), `qbt_stall_timeout`
//!   (QBT-TORRENT-5021) and `qbt_stall_failure_path` (QBT-TORRENT-5023), in
//!   parity_torrent/torrent_failed.rs.
//! - `son_tracked_imported` (SON-TORRENT-0103..0108) and `rad_import_verify`
//!   (RAD-TORRENT-0001..0005), in parity_torrent/torrent_verify.rs.
//! - `son_track_resolve` (SON-TORRENT-0109..0111) and `rad_track_resolve`
//!   (RAD-TORRENT-0007, 0008, 0011, 0012), in parity_torrent/torrent_track.rs.
//!
//! The last three files run on the AppUseCase test seam
//! (`scryer_application::parity_support::completed_download`, ledger P53).
//!
//! The seed-goal and config suites live in
//! crates/scryer-infrastructure-acquisition/tests/parity_torrent.rs (which also
//! maps SON-TORRENT-0031, 0032, 0119, 0120 through the artifact resolver).
//!
//! Unmapped (tests: []), with reasons: SON-TORRENT-0112..0118, 0121..0124 and
//! 0126 and RAD-TORRENT-0009, 0010 are listed with their reasons in the header
//! of parity_torrent/torrent_tracked.rs. QBittorrentFixture 0001..0075 are not
//! covered here; their reasons are in the infra-acquisition header. 0077..0096
//! are waived (D21).

#[path = "parity_torrent/torrent_tracked.rs"]
mod torrent_tracked;

#[path = "parity_torrent/torrent_failed.rs"]
mod torrent_failed;

#[path = "parity_torrent/torrent_verify.rs"]
mod torrent_verify;

#[path = "parity_torrent/torrent_track.rs"]
mod torrent_track;
