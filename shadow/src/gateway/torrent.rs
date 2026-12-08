//! Torrent identity from the bytes Scryer uploads or the magnet it sends: the hashes are
//! taken over the raw `info` span as it sits in the file (what libtorrent hashes), never
//! over a re-encoding, which would change the bytes of a non-canonical torrent.

use std::ops::Range;

use anyhow::{Result, bail};

/// What the gateway keeps of an uploaded `.torrent`.
#[derive(Debug, Clone, PartialEq)]
pub struct TorrentMeta {
    /// SHA-1 of `info`, when it has `pieces` (v1 or hybrid).
    pub v1: Option<String>,
    /// SHA-256 of `info`, when it has `meta version` 2 (v2 or hybrid, BEP 52).
    pub v2: Option<String>,
    pub name: String,
    /// Sum of file lengths (v1 `length`/`files`, else the v2 `file tree` leaves).
    pub size: u64,
}

impl TorrentMeta {
    /// The id qBittorrent gives the torrent (libtorrent `get_best()`): the truncated v2
    /// hash whenever there is one, else the v1 hash.
    pub fn id(&self) -> String {
        match (&self.v2, &self.v1) {
            (Some(v2), _) => v2[..40].to_string(),
            (None, Some(v1)) => v1.clone(),
            (None, None) => unreachable!("parse_torrent refuses a torrent with neither hash"),
        }
    }
}

/// Lowercase hex SHA-1 of the bencoded `info` dict.
#[cfg(test)]
pub fn info_hash(torrent: &[u8]) -> Result<String> {
    let info = info_span(torrent)?;
    Ok(sha1_hex(&torrent[info]))
}

pub fn parse_torrent(t: &[u8]) -> Result<TorrentMeta> {
    let span = info_span(t)?;
    let info = dict(t, span.start)?;
    let get = |k: &[u8]| {
        info.iter()
            .find(|(key, _)| *key == k)
            .map(|(_, r)| r.clone())
    };
    let name = match get(b"name") {
        Some(r) => String::from_utf8_lossy(string(t, r.start)?.0).into_owned(),
        None => String::new(),
    };
    let size = match (get(b"length"), get(b"files")) {
        (Some(r), _) => int(&t[r])?,
        (None, Some(files)) => {
            let mut sum = 0u64;
            for f in list(t, files.start)? {
                if let Some((_, r)) = dict(t, f.start)?.into_iter().find(|(k, _)| *k == b"length") {
                    sum = sum.saturating_add(int(&t[r])?);
                }
            }
            sum
        }
        _ => match get(b"file tree") {
            Some(r) => tree_size(t, r.start)?,
            None => 0,
        },
    };
    let raw = &t[span];
    let m = TorrentMeta {
        v1: get(b"pieces").map(|_| sha1_hex(raw)),
        v2: get(b"meta version")
            .filter(|r| &t[r.clone()] == b"i2e")
            .map(|_| sha256_hex(raw)),
        name,
        size,
    };
    if m.v1.is_none() && m.v2.is_none() {
        bail!("torrent info has neither pieces nor meta version 2");
    }
    Ok(m)
}

/// The torrent with only its URL-free top-level keys (`info`, BEP 52 `piece layers`,
/// `creation date`): `announce`, `announce-list`, `url-list`, `httpseeds`, `comment` and
/// anything else that may carry a private tracker's passkey are dropped. Kept values are
/// spliced byte for byte, so the info hash is unchanged.
pub fn without_trackers(t: &[u8]) -> Result<Vec<u8>> {
    info_span(t)?;
    let mut out = b"d".to_vec();
    for (k, r) in dict(t, 0)? {
        if [&b"info"[..], b"piece layers", b"creation date"].contains(&k) {
            out.extend(format!("{}:", k.len()).as_bytes());
            out.extend(k);
            out.extend(&t[r]);
        }
    }
    out.push(b'e');
    Ok(out)
}

/// Sum of the `length`s in a BEP 52 `file tree`: a leaf is the dict under the empty key.
/// Depth is bounded: `info_span` already walked the whole torrent through `skip`.
fn tree_size(t: &[u8], i: usize) -> Result<u64> {
    let mut sum = 0u64;
    for (k, r) in dict(t, i)? {
        let n = if k.is_empty() {
            match dict(t, r.start)?.into_iter().find(|(k, _)| *k == b"length") {
                Some((_, l)) => int(&t[l])?,
                None => 0,
            }
        } else {
            tree_size(t, r.start)?
        };
        sum = sum.saturating_add(n);
    }
    Ok(sum)
}

/// The btih of a magnet (40 hex or 32 base32 chars) as lowercase hex.
pub fn magnet_hash(uri: &str) -> Option<String> {
    let q = uri
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("magnet:?"))
        .map(|_| &uri[8..])?;
    url::form_urlencoded::parse(q.as_bytes()).find_map(|(k, v)| {
        let h = v
            .get(..9)
            .filter(|p| k == "xt" && p.eq_ignore_ascii_case("urn:btih:"))
            .map(|_| &v[9..])?;
        match h.len() {
            40 if h.bytes().all(|b| b.is_ascii_hexdigit()) => Some(h.to_ascii_lowercase()),
            32 => base32(h).map(|b| hex(&b)),
            _ => None,
        }
    })
}

/// Magnet `dn` (display name), if any.
pub fn magnet_name(uri: &str) -> Option<String> {
    let q = uri.split_once('?')?.1;
    url::form_urlencoded::parse(q.as_bytes()).find_map(|(k, v)| (k == "dn").then(|| v.into_owned()))
}

/// SHA-1 hex: fixed by BitTorrent v1 (info hash) and by `Recorded::body_sha1`.
#[allow(clippy::disallowed_types)]
pub fn sha1_hex(b: &[u8]) -> String {
    use sha1::Digest;
    hex(&sha1::Sha1::digest(b))
}

/// SHA-256 hex: fixed by BitTorrent v2 (BEP 52 info hash).
#[allow(clippy::disallowed_types)]
fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(b))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn base32(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut buf, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes().map(|c| c.to_ascii_uppercase()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        buf = (buf << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// A minimal bencode walker: just enough to find raw value spans.

const MAX_DEPTH: u32 = 64;

fn info_span(t: &[u8]) -> Result<Range<usize>> {
    match dict(t, 0)?.into_iter().find(|(k, _)| *k == b"info") {
        Some((_, r)) if t.get(r.start) == Some(&b'd') => Ok(r),
        Some(_) => bail!("torrent info is not a dictionary"),
        None => bail!("torrent has no info dictionary"),
    }
}

/// `(key, raw value span)` of the dict starting at `i`.
fn dict(t: &[u8], i: usize) -> Result<Vec<(&[u8], Range<usize>)>> {
    if t.get(i) != Some(&b'd') {
        bail!("expected a dictionary at {i}");
    }
    let (mut out, mut j) = (Vec::new(), i + 1);
    while t.get(j) != Some(&b'e') {
        let (k, v) = string(t, j)?;
        let end = skip(t, v, 1)?;
        out.push((k, v..end));
        j = end;
    }
    Ok(out)
}

fn list(t: &[u8], i: usize) -> Result<Vec<Range<usize>>> {
    if t.get(i) != Some(&b'l') {
        bail!("expected a list at {i}");
    }
    let (mut out, mut j) = (Vec::new(), i + 1);
    while t.get(j) != Some(&b'e') {
        let end = skip(t, j, 1)?;
        out.push(j..end);
        j = end;
    }
    Ok(out)
}

/// The index just past the value starting at `i`.
fn skip(t: &[u8], i: usize, depth: u32) -> Result<usize> {
    if depth > MAX_DEPTH {
        bail!("bencode nested too deep");
    }
    match t.get(i) {
        Some(b'i') => match t[i..].iter().position(|&b| b == b'e') {
            Some(p) => Ok(i + p + 1),
            None => bail!("unterminated integer"),
        },
        Some(b'l' | b'd') => {
            let mut j = i + 1;
            while t.get(j) != Some(&b'e') {
                j = skip(t, j, depth + 1)?;
            }
            Ok(j + 1)
        }
        Some(c) if c.is_ascii_digit() => Ok(string(t, i)?.1),
        _ => bail!("bad bencode at {i}"),
    }
}

/// The byte string at `i` and the index just past it.
fn string(t: &[u8], i: usize) -> Result<(&[u8], usize)> {
    let Some(colon) = t.get(i..).and_then(|s| s.iter().position(|&b| b == b':')) else {
        bail!("bad string at {i}");
    };
    let len: usize = std::str::from_utf8(&t[i..i + colon])?.parse()?;
    let start = i + colon + 1;
    match start.checked_add(len).filter(|&e| e <= t.len()) {
        Some(end) => Ok((&t[start..end], end)),
        None => bail!("string past the end at {i}"),
    }
}

fn int(raw: &[u8]) -> Result<u64> {
    match raw.strip_prefix(b"i").and_then(|r| r.strip_suffix(b"e")) {
        Some(n) => Ok(std::str::from_utf8(n)?.parse()?),
        None => bail!("not an integer"),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_types)] // independent reference hashes for the fixtures
mod tests {
    use super::*;
    use sha1::{Digest, Sha1};
    use sha2::Sha256;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// A .torrent with `info` written by hand, so the expected hash is over bytes this
    /// test wrote, not over a re-encoding by the code under test.
    fn torrent_with(info: &str) -> Vec<u8> {
        format!("d8:announce9:http://t/4:info{info}7:comment2:hie").into_bytes()
    }

    #[test]
    fn info_hash_matches_fixture() {
        let info =
            "d6:lengthi1234e4:name5:a.mkv12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAe";
        let t = torrent_with(info);
        assert_eq!(info_hash(&t).unwrap(), hex(&Sha1::digest(info.as_bytes())));
        let m = parse_torrent(&t).unwrap();
        assert_eq!(
            (m.name.as_str(), m.size, m.v2.as_deref()),
            ("a.mkv", 1234, None)
        );
        assert_eq!(m.id(), m.v1.clone().unwrap());

        // Keys out of order: a re-encode would sort them and change the hash; the hash
        // is over the bytes as they sit in the file (what qBittorrent hashes).
        let unsorted = "d4:name4:pack5:filesld6:lengthi10e4:pathl1:aeed6:lengthi5e4:pathl1:beee12:piece lengthi16384e6:pieces20:BBBBBBBBBBBBBBBBBBBBe";
        let t = torrent_with(unsorted);
        assert_eq!(
            info_hash(&t).unwrap(),
            hex(&Sha1::digest(unsorted.as_bytes()))
        );
        assert_eq!(parse_torrent(&t).unwrap().size, 15);

        assert!(info_hash(b"d4:infod4:name").is_err(), "truncated");
        assert!(info_hash(b"d8:announce1:xe").is_err(), "no info");
        let mut deep = b"d4:info".to_vec();
        deep.extend([b'l'; 10_000]);
        assert!(
            info_hash(&deep).is_err(),
            "deep nesting is refused, not a stack overflow"
        );
    }

    #[test]
    fn hybrid_and_v2_torrents_take_qbittorrents_id() {
        // qBittorrent's id is the truncated v2 hash whenever the torrent has one.
        let hybrid =
            "d12:meta versioni2e4:name1:a12:piece lengthi16384e6:pieces20:CCCCCCCCCCCCCCCCCCCCe";
        let m = parse_torrent(&torrent_with(hybrid)).unwrap();
        let v2 = hex(&Sha256::digest(hybrid.as_bytes()));
        assert_eq!(m.v1, Some(hex(&Sha1::digest(hybrid.as_bytes()))));
        assert_eq!(m.v2.as_deref(), Some(v2.as_str()));
        assert_eq!(m.id(), v2[..40]);
        // v2-only: the size is the sum of the `file tree` leaves (a/ 7, b/c 5).
        let v2_only = "d9:file treed1:ad0:d6:lengthi7eee1:bd1:cd0:d6:lengthi5eeeee12:meta versioni2e4:name1:a12:piece lengthi16384ee";
        let m = parse_torrent(&torrent_with(v2_only)).unwrap();
        assert_eq!(m.size, 12);
        assert_eq!(
            (m.v1.clone(), m.id()),
            (
                None,
                hex(&Sha256::digest(v2_only.as_bytes()))[..40].to_string()
            )
        );
    }

    #[test]
    fn magnet_hash_reads_hex_and_base32() {
        let hex = "000102030405060708090a0b0c0d0e0f10111213";
        assert_eq!(
            magnet_hash("magnet:?dn=x&xt=urn:btih:000102030405060708090A0B0C0D0E0F10111213")
                .as_deref(),
            Some(hex)
        );
        assert_eq!(
            magnet_hash("magnet:?xt=urn:btih:AAAQEAYEAUDAOCAJBIFQYDIOB4IBCEQT&tr=x").as_deref(),
            Some(hex)
        );
        assert_eq!(
            magnet_hash("magnet:?xt=urn:btih:aaaqeayeaudaocajbifqydiob4ibceqt").as_deref(),
            Some(hex)
        );
        assert_eq!(magnet_hash("magnet:?xt=urn:btih:zz"), None);
        assert_eq!(magnet_hash("http://x/y.torrent"), None);
    }
}
