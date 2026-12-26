//! SQLite journal: an append-only event log plus the persisted virtual entries.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsOp {
    Link,
    Rename,
    Unlink,
    Mkdir,
    Rmdir,
    Create,
    Write,
    Setattr,
    Symlink,
    VanishedRead,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsEvent {
    pub at: DateTime<Utc>,
    pub op: FsOp,
    pub path: String,
    pub path2: Option<String>,
    pub size: Option<u64>,
    pub result: String,
}

pub struct Journal {
    conn: Mutex<Connection>,
}

impl Journal {
    pub fn open(path: &Path) -> Result<Journal> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT, json TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS entries(vpath TEXT PRIMARY KEY, json TEXT NOT NULL);",
        )?;
        Ok(Journal {
            conn: Mutex::new(conn),
        })
    }

    /// Appends an event and returns its sequence number (1, 2, ...).
    pub fn append(&self, ev: &FsEvent) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO events(json) VALUES (?1)",
            [serde_json::to_string(ev)?],
        )?;
        Ok(conn.last_insert_rowid() as u64)
    }

    /// Events with `seq > after`, oldest first, at most `limit`.
    pub fn events_after(&self, seq: u64, limit: usize) -> Result<Vec<(u64, FsEvent)>> {
        // A cursor past i64::MAX can have no later event; do not let it wrap negative.
        let Ok(seq) = i64::try_from(seq) else {
            return Ok(Vec::new());
        };
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.conn.lock().unwrap();
        let mut st =
            conn.prepare("SELECT seq, json FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2")?;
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

    /// Deletes, then puts, then the optional event, in one transaction, so a crash
    /// cannot leave a tree change without its event. Returns the event's sequence number.
    pub fn apply_batch<T: Serialize>(
        &self,
        puts: &[(&str, &T)],
        deletes: &[&str],
        ev: Option<&FsEvent>,
    ) -> Result<Option<u64>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut del = tx.prepare_cached("DELETE FROM entries WHERE vpath = ?1")?;
            for vpath in deletes {
                del.execute([vpath])?;
            }
            let mut put = tx.prepare_cached(
                "INSERT INTO entries(vpath, json) VALUES (?1, ?2)
                 ON CONFLICT(vpath) DO UPDATE SET json = excluded.json",
            )?;
            for (vpath, e) in puts {
                put.execute(params![vpath, serde_json::to_string(e)?])?;
            }
        }
        let seq = match ev {
            Some(ev) => {
                tx.execute(
                    "INSERT INTO events(json) VALUES (?1)",
                    [serde_json::to_string(ev)?],
                )?;
                Some(tx.last_insert_rowid() as u64)
            }
            None => None,
        };
        tx.commit()?;
        Ok(seq)
    }

    pub fn entries<T: DeserializeOwned>(&self) -> Result<Vec<(String, T)>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT vpath, json FROM entries ORDER BY vpath")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (vpath, json) = row?;
            out.push((vpath, serde_json::from_str(&json)?));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(path: &str) -> FsEvent {
        FsEvent {
            at: Utc::now(),
            op: FsOp::Link,
            path: path.into(),
            path2: None,
            size: None,
            result: "ok".into(),
        }
    }

    #[test]
    fn append_returns_increasing_seq() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::open(&d.path().join("j.db")).unwrap();
        assert_eq!(j.append(&ev("/a")).unwrap(), 1);
        assert_eq!(j.append(&ev("/b")).unwrap(), 2);
    }

    #[test]
    fn events_after_is_exclusive_and_limited() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::open(&d.path().join("j.db")).unwrap();
        for p in ["/a", "/b", "/c"] {
            j.append(&ev(p)).unwrap();
        }
        let got = j.events_after(1, 1).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, 2);
        assert_eq!(got[0].1.path, "/b");
    }

    #[test]
    fn entries_survive_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("j.db");
        let j = Journal::open(&p).unwrap();
        let (x, y) = (serde_json::json!({"k": 1}), serde_json::json!({"k": 2}));
        j.apply_batch(&[("/x", &x), ("/y", &y)], &[], None).unwrap();
        j.apply_batch::<serde_json::Value>(&[], &["/y"], None)
            .unwrap();
        drop(j);
        let got: Vec<(String, serde_json::Value)> = Journal::open(&p).unwrap().entries().unwrap();
        assert_eq!(got, vec![("/x".to_string(), serde_json::json!({"k": 1}))]);
    }

    #[test]
    fn events_after_huge_cursor_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::open(&d.path().join("j.db")).unwrap();
        j.append(&ev("/a")).unwrap();
        assert!(j.events_after(u64::MAX, 10).unwrap().is_empty());
    }

    #[test]
    fn apply_commits_entry_and_event_together() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::open(&d.path().join("j.db")).unwrap();
        j.apply_batch(&[("/old", &serde_json::json!(0))], &[], None)
            .unwrap();
        let seq = j
            .apply_batch(
                &[("/new", &serde_json::json!(1))],
                &["/old"],
                Some(&ev("/new")),
            )
            .unwrap();
        assert_eq!(seq, Some(1));
        let got: Vec<(String, serde_json::Value)> = j.entries().unwrap();
        assert_eq!(got, vec![("/new".to_string(), serde_json::json!(1))]);
        assert_eq!(j.events_after(0, 10).unwrap().len(), 1);
    }

    #[test]
    fn apply_rolls_back_entry_when_event_insert_fails() {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::open(&d.path().join("j.db")).unwrap();
        j.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE events")
            .unwrap();
        assert!(
            j.apply_batch(&[("/x", &serde_json::json!(1))], &[], Some(&ev("/x")))
                .is_err()
        );
        let got: Vec<(String, serde_json::Value)> = j.entries().unwrap();
        assert!(got.is_empty());
    }
}
