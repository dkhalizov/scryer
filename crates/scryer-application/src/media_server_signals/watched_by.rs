//! fork (P160): who watched which episode, for administrators.
//!
//! Reads the audience plays the sweep stores (every account on the server,
//! linked or not) against the episodes that are on disk or that anyone
//! watched: a watched episode still counts once its file is deleted (P165).
//! Viewing habits are private, so every entry point asks for the permission that manages the
//! media-server connections themselves.
//!
//! A connection whose audience was never read is left out, and with none left
//! there is no answer, not an empty one. After a failed sweep the last rows
//! still answer, under the date they were read.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use scryer_domain::{AppPermission, LibraryPermission, User};

use super::SIGNAL_SYNC_PROVIDERS;
use crate::{AppResult, AppUseCase, TitleCatalogWatchedFilter};

/// Whether the stored plays can answer who watched what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchHistoryState {
    /// No media-server connection is turned on.
    NoServer,
    /// No enabled connection has a read on record.
    NotRead,
    /// At least one enabled connection was read.
    Read,
}

/// An account on a media server, with the name that server gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchAccount {
    pub external_account_id: String,
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchHistoryStatus {
    pub state: WatchHistoryState,
    /// The oldest of the shown connections' last reads.
    pub as_of: Option<DateTime<Utc>>,
    /// Everyone who played an episode of a Scryer title.
    pub accounts: Vec<WatchAccount>,
}

/// One episode and one account that played it, or no account when it is on
/// disk and nobody did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchedEpisodeRow {
    pub title_id: String,
    pub collection_id: String,
    pub episode_id: String,
    pub is_special: bool,
    pub on_disk: bool,
    pub account: Option<WatchAccount>,
    pub last_played_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpisodeWatcher {
    pub account: WatchAccount,
    pub last_watched_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpisodeWatchedBy {
    pub episode_id: String,
    pub collection_id: String,
    pub on_disk: bool,
    pub watchers: Vec<EpisodeWatcher>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleWatcher {
    pub account: WatchAccount,
    pub watched_episodes: i64,
    pub last_watched_at: Option<DateTime<Utc>>,
}

/// One title's answer, over its episodes that are on disk or that anyone
/// watched. The counts leave specials out; `episodes` lists them too. Unlike the title's episode progress, an
/// episode on disk counts whether or not it has a past air date.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitleWatchedBy {
    pub episode_count: i64,
    pub watchers: Vec<TitleWatcher>,
    pub episodes: Vec<EpisodeWatchedBy>,
}

impl TitleWatchedBy {
    /// `rows` are one title's, with an episode's rows next to each other.
    fn from_rows(rows: Vec<WatchedEpisodeRow>) -> Self {
        let mut title = Self::default();
        let mut watchers: BTreeMap<String, TitleWatcher> = BTreeMap::new();
        for row in rows {
            if title
                .episodes
                .last()
                .is_none_or(|episode| episode.episode_id != row.episode_id)
            {
                title.episode_count += i64::from(!row.is_special);
                title.episodes.push(EpisodeWatchedBy {
                    episode_id: row.episode_id,
                    collection_id: row.collection_id,
                    on_disk: row.on_disk,
                    watchers: Vec::new(),
                });
            }
            let Some(account) = row.account else {
                continue;
            };
            if !row.is_special {
                let watcher = watchers
                    .entry(account.external_account_id.clone())
                    .or_insert_with(|| TitleWatcher {
                        account: account.clone(),
                        watched_episodes: 0,
                        last_watched_at: None,
                    });
                watcher.watched_episodes += 1;
                watcher.last_watched_at = watcher.last_watched_at.max(row.last_played_at);
            }
            if let Some(episode) = title.episodes.last_mut() {
                episode.watchers.push(EpisodeWatcher {
                    account,
                    last_watched_at: row.last_played_at,
                });
            }
        }
        title.watchers = watchers.into_values().collect();
        title
            .watchers
            .sort_by_key(|watcher| std::cmp::Reverse(watcher.watched_episodes));
        title
    }
}

impl AppUseCase {
    /// The state, the age of the answer, and the connections it comes from:
    /// the enabled ones that were read.
    async fn watch_history_source(
        &self,
    ) -> AppResult<(WatchHistoryState, Option<DateTime<Utc>>, Vec<String>)> {
        let integrations = &self.services.integrations;
        let mut enabled = integrations.media_server_connections.list(None).await?;
        enabled.retain(|connection| {
            connection.enabled && SIGNAL_SYNC_PROVIDERS.contains(&connection.provider)
        });
        if enabled.is_empty() {
            return Ok((WatchHistoryState::NoServer, None, Vec::new()));
        }
        let signals = &integrations.media_server_signals;
        let mut read_at: HashMap<String, DateTime<Utc>> = signals
            .audience_reads()
            .await?
            .into_iter()
            .map(|read| (read.connection_id, read.read_at))
            .collect();
        if enabled
            .iter()
            .any(|connection| !read_at.contains_key(&connection.id))
        {
            for (connection_id, at) in signals.audience_rows_read_at().await? {
                read_at.entry(connection_id).or_insert(at);
            }
        }
        let (connection_ids, reads): (Vec<String>, Vec<DateTime<Utc>>) = enabled
            .into_iter()
            .filter_map(|connection| {
                let at = *read_at.get(&connection.id)?;
                Some((connection.id, at))
            })
            .unzip();
        let as_of = reads.into_iter().min();
        let state = as_of.map_or(WatchHistoryState::NotRead, |_| WatchHistoryState::Read);
        Ok((state, as_of, connection_ids))
    }

    async fn require_watch_history_access(&self, actor: &User) -> AppResult<()> {
        self.require_app_permission(actor, AppPermission::ManageSystemSettings)
            .await
    }

    /// `with_accounts` false leaves the accounts out and saves their read.
    pub async fn watch_history_status(
        &self,
        actor: &User,
        with_accounts: bool,
    ) -> AppResult<WatchHistoryStatus> {
        self.require_watch_history_access(actor).await?;
        let (state, as_of, connection_ids) = self.watch_history_source().await?;
        let accounts = if with_accounts {
            self.services
                .integrations
                .media_server_signals
                .episode_audience_accounts(&connection_ids)
                .await?
        } else {
            Vec::new()
        };
        Ok(WatchHistoryStatus {
            state,
            as_of,
            accounts,
        })
    }

    /// Who watched each of `title_ids`, from one read of the plays. A title
    /// the actor may not see is absent, and so is every title while the
    /// history is not read.
    pub async fn titles_watched_by(
        &self,
        actor: &User,
        title_ids: &[String],
    ) -> AppResult<HashMap<String, TitleWatchedBy>> {
        self.require_watch_history_access(actor).await?;
        let (state, _, connection_ids) = self.watch_history_source().await?;
        if state != WatchHistoryState::Read {
            return Ok(HashMap::new());
        }
        let title_ids = self
            .filter_title_ids_for_permission(actor, title_ids, LibraryPermission::View)
            .await?;
        let mut rows: HashMap<String, Vec<WatchedEpisodeRow>> = title_ids
            .iter()
            .map(|title_id| (title_id.clone(), Vec::new()))
            .collect();
        for row in self
            .services
            .integrations
            .media_server_signals
            .watched_episodes_for_titles(&connection_ids, &title_ids)
            .await?
        {
            rows.entry(row.title_id.clone()).or_default().push(row);
        }
        Ok(rows
            .into_iter()
            .map(|(title_id, rows)| (title_id, TitleWatchedBy::from_rows(rows)))
            .collect())
    }

    /// Name the connections a watched filter reads, or none while the history
    /// is not read, so that the filter then matches no title.
    pub(crate) async fn resolve_watched_filter(
        &self,
        actor: &User,
        filter: &mut TitleCatalogWatchedFilter,
    ) -> AppResult<()> {
        self.require_watch_history_access(actor).await?;
        (_, _, filter.connection_ids) = self.watch_history_source().await?;
        Ok(())
    }
}
