//! What either side did, as comparable rows, and the SQLite store the collectors fill.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Stack,
    Shadow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    WatchlistAdd,
    Grab,
    Import,
    Upgrade,
    Rename,
    Delete,
    Unmonitor,
    Subtitle,
    PlexRefresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Facet {
    Movie,
    Series,
}

/// Movies are keyed by tmdb, series by tvdb + season + episode; a whole-season action has
/// `episode: None`, a whole-series one `season: None` too. An id the source did not know
/// is `None` (arrs write 0 for it; collectors turn that into `None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemKey {
    pub facet: Facet,
    pub tmdb: Option<u64>,
    pub tvdb: Option<u64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

impl ItemKey {
    pub fn movie(tmdb: Option<u64>) -> Self {
        ItemKey {
            facet: Facet::Movie,
            tmdb,
            tvdb: None,
            season: None,
            episode: None,
        }
    }

    pub fn series(
        tvdb: Option<u64>,
        tmdb: Option<u64>,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> Self {
        ItemKey {
            facet: Facet::Series,
            tmdb,
            tvdb,
            season,
            episode,
        }
    }

    /// Whether `self` is `x` or holds it: same title (movies by tmdb, series by tvdb), and
    /// a season- or series-level key covers its episodes. Keys without that id cover nothing.
    pub fn covers(&self, x: &ItemKey) -> bool {
        self.facet == x.facet
            && match self.facet {
                Facet::Movie => self.tmdb.is_some() && self.tmdb == x.tmdb,
                Facet::Series => self.tvdb.is_some() && self.tvdb == x.tvdb,
            }
            && self.season.is_none_or(|n| Some(n) == x.season)
            && self.episode.is_none_or(|n| Some(n) == x.episode)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub side: Side,
    pub kind: Kind,
    pub item: ItemKey,
    pub at: DateTime<Utc>,
    /// Unique per source row; inserting it twice keeps the first.
    pub source_ref: String,
    /// Release name, hash, path, quality, custom-format score, ...
    pub detail: serde_json::Value,
    pub manual: bool,
}

/// SQLite `actions` table (one JSON row per action, unique `source_ref`), a cursor per
/// source, and the last monitored snapshot.
pub struct Store {
    pub(super) conn: Mutex<Connection>,
}

fn title_key(movie: bool, title: &str) -> String {
    format!("{}:{}", if movie { 'm' } else { 's' }, title.to_lowercase())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::from(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn memory() -> Result<Self> {
        Self::from(Connection::open_in_memory()?)
    }

    fn from(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS actions(id INTEGER PRIMARY KEY AUTOINCREMENT,
                source_ref TEXT NOT NULL UNIQUE, at_ms INTEGER NOT NULL, json TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS actions_at ON actions(at_ms);
             CREATE TABLE IF NOT EXISTS cursors(name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS monitored(scope TEXT NOT NULL, key TEXT NOT NULL, monitored INTEGER NOT NULL,
                PRIMARY KEY(scope, key));
             CREATE TABLE IF NOT EXISTS titles(key TEXT PRIMARY KEY, tmdb INTEGER, tvdb INTEGER);
             CREATE TABLE IF NOT EXISTS suppressed(source_ref TEXT PRIMARY KEY);",
        )?;
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    /// Stores the actions not yet seen (by `source_ref`) and not absorbed into another
    /// (`absorb`); returns how many were new.
    pub fn insert_many(&self, actions: &[Action]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut n = 0;
        for a in actions {
            n += tx.execute(
                "INSERT OR IGNORE INTO actions(source_ref, at_ms, json)
                 SELECT ?1, ?2, ?3 WHERE NOT EXISTS (SELECT 1 FROM suppressed WHERE source_ref = ?1)",
                params![
                    a.source_ref,
                    a.at.timestamp_millis(),
                    serde_json::to_string(a)?
                ],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// Drops these rows and remembers their refs, so a later poll that reads them again
    /// does not bring them back.
    pub fn absorb(&self, refs: &[String]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for r in refs {
            tx.execute("DELETE FROM actions WHERE source_ref = ?1", [r])?;
            tx.execute(
                "INSERT OR IGNORE INTO suppressed(source_ref) VALUES (?1)",
                [r],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// Sticky title -> ids map: titles are only ever added, because Maintainerr's DELETE
    /// removes the item from the arr, so by the time its log is read the title is gone from
    /// the arr's own list. `(movie, title, tmdb, tvdb)`.
    pub fn remember_titles(&self, titles: &[(bool, &str, Option<u64>, Option<u64>)]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (movie, title, tmdb, tvdb) in titles {
            tx.execute(
                "INSERT INTO titles(key, tmdb, tvdb) VALUES (?1, ?2, ?3) ON CONFLICT(key)
                 DO UPDATE SET tmdb = COALESCE(excluded.tmdb, tmdb), tvdb = COALESCE(excluded.tvdb, tvdb)",
                params![title_key(*movie, title), tmdb, tvdb],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// `(tmdb, tvdb)` last seen for this title, whether or not the arr still lists it.
    pub fn ids_by_title(
        &self,
        movie: bool,
        title: &str,
    ) -> Result<Option<(Option<u64>, Option<u64>)>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT tmdb, tvdb FROM titles WHERE key = ?1",
                [title_key(movie, title)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Actions with `from <= at < to`, oldest first.
    pub fn range(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Action>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare(
            "SELECT json FROM actions WHERE at_ms >= ?1 AND at_ms < ?2 ORDER BY at_ms, id",
        )?;
        let rows = st.query_map([from.timestamp_millis(), to.timestamp_millis()], |r| {
            r.get::<_, String>(0)
        })?;
        rows.map(|j| Ok(serde_json::from_str(&j?)?)).collect()
    }

    pub fn cursor(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT value FROM cursors WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_cursor(&self, name: &str, value: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO cursors(name, value) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            [name, value],
        )?;
        Ok(())
    }

    /// Rewrites one stored action in place (the fs collector attaches file operations to
    /// an action the audit collector inserted earlier). Returns false when `source_ref` is
    /// not stored.
    pub fn patch(&self, source_ref: &str, f: impl FnOnce(&mut Action)) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let json: Option<String> = conn
            .query_row(
                "SELECT json FROM actions WHERE source_ref = ?1",
                [source_ref],
                |r| r.get(0),
            )
            .optional()?;
        let Some(json) = json else { return Ok(false) };
        let mut a: Action = serde_json::from_str(&json)?;
        f(&mut a);
        conn.execute(
            "UPDATE actions SET json = ?2 WHERE source_ref = ?1",
            params![source_ref, serde_json::to_string(&a)?],
        )?;
        Ok(true)
    }

    /// Replaces `scope`'s monitored snapshot with `now` and returns the keys that were
    /// monitored in the old one and are not in the new one. The first call (empty
    /// snapshot) returns nothing. Scopes (`stack`, `shadow`) never see each other's rows.
    pub fn swap_monitored(&self, scope: &str, now: &[(String, bool)]) -> Result<Vec<String>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let old: HashMap<String, bool> = {
            let mut st = tx.prepare("SELECT key, monitored FROM monitored WHERE scope = ?1")?;
            st.query_map([scope], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let flipped = now
            .iter()
            .filter(|(k, m)| !m && old.get(k) == Some(&true))
            .map(|(k, _)| k.clone())
            .collect();
        tx.execute("DELETE FROM monitored WHERE scope = ?1", [scope])?;
        for (k, m) in now {
            tx.execute(
                "INSERT OR REPLACE INTO monitored(scope, key, monitored) VALUES (?1, ?2, ?3)",
                params![scope, k, m],
            )?;
        }
        tx.commit()?;
        Ok(flipped)
    }
}
