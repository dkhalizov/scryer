//! Recordings store: every call the gateway answers locally (writes, refusals, adds),
//! for the checker. Same shape as the fs journal: append-only JSON rows in SQLite.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::allowlist::strip_credentials;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Qbit,
    Plex,
    Prowlarr,
    /// Bootstrap only: Scryer's SourceImport reads (P68 final check).
    Sonarr,
    Radarr,
    /// Scryer's importSeerrRequests read (P89).
    Seerr,
    /// plex.tv, discover.provider.plex.tv, rss.plex.tv through the egress proxy.
    PlexTv,
    /// The egress proxy's refused CONNECTs (path = the target).
    Egress,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    pub at: DateTime<Utc>,
    pub service: Service,
    pub method: String,
    pub path: String,
    pub query: String,
    pub body_sha1: Option<String>,
    pub note: String,
}

pub struct Recorder {
    conn: Mutex<Connection>,
}

impl Recorder {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS records(seq INTEGER PRIMARY KEY AUTOINCREMENT, json TEXT NOT NULL);",
        )?;
        Ok(Recorder {
            conn: Mutex::new(conn),
        })
    }

    /// Appends a recording and returns its sequence number (1, 2, ...). Credentials in
    /// the query (`apikey`, `X-Plex-Token`) are dropped here, so no caller can store one.
    pub fn record(&self, r: &Recorded) -> Result<u64> {
        let r = Recorded {
            query: strip_credentials(&r.query),
            ..r.clone()
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO records(json) VALUES (?1)",
            [serde_json::to_string(&r)?],
        )?;
        Ok(conn.last_insert_rowid() as u64)
    }

    /// Recordings with `seq > after`, oldest first, at most `limit`.
    pub fn after(&self, seq: u64, limit: usize) -> Result<Vec<(u64, Recorded)>> {
        // A cursor past i64::MAX can have no later row; do not let it wrap negative.
        let Ok(seq) = i64::try_from(seq) else {
            return Ok(Vec::new());
        };
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.conn.lock().unwrap();
        let mut st =
            conn.prepare("SELECT seq, json FROM records WHERE seq > ?1 ORDER BY seq LIMIT ?2")?;
        let rows = st.query_map(params![seq, limit], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, json) = row?;
            out.push((seq, serde_json::from_str(&json)?));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str, query: &str) -> Recorded {
        Recorded {
            at: Utc::now(),
            service: Service::Qbit,
            method: "POST".into(),
            path: path.into(),
            query: query.into(),
            body_sha1: Some("da39a3ee5e6b4b0d3255bfef95601890afd80709".into()),
            note: "recorded".into(),
        }
    }

    #[test]
    fn recorder_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("r.db");
        let a = rec("/api/v2/torrents/add", "");
        let b = rec("/api/v2/torrents/delete", "hashes=abc");
        {
            let r = Recorder::open(&db).unwrap();
            assert_eq!(r.record(&a).unwrap(), 1);
            assert_eq!(r.record(&b).unwrap(), 2);
        }
        let r = Recorder::open(&db).unwrap();
        assert_eq!(r.after(0, 10).unwrap(), vec![(1, a), (2, b.clone())]);
        assert_eq!(r.after(1, 1).unwrap(), vec![(2, b)]);
        assert!(r.after(2, 10).unwrap().is_empty());
        assert!(r.after(u64::MAX, 10).unwrap().is_empty());
    }

    #[test]
    fn recorder_drops_credentials_from_query() {
        let d = tempfile::tempdir().unwrap();
        let r = Recorder::open(&d.path().join("r.db")).unwrap();
        r.record(&rec(
            "/library/sections/2/refresh",
            "path=%2Ftv&X-Plex-Token=secret&apikey=k",
        ))
        .unwrap();
        assert_eq!(r.after(0, 1).unwrap()[0].1.query, "path=%2Ftv");
    }
}
