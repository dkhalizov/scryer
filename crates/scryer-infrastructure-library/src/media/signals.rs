//! Dual-dialect storage for media-server watch signals (RFC 137 section 7.3).
//!
//! Three tables: the normalized per-user observations, the roster of links a
//! sweep read them through, and one sync-state row per connection. Two more
//! hold the audience read: every account's plays, linked or not, and when
//! each connection's audience was last read in full.
//!
//! # The generation swap
//!
//! [`MediaServerSignalStore::replace_participant_signals`] is the only write
//! that matters, and it is the reason `sync_generation` exists. Providers
//! answer "what has this person played", never "what has this person unplayed",
//! so the absence of an item in a sweep is the only evidence that it is no
//! longer played. The swap turns that absence into a deletion:
//!
//! 1. take the participant's next generation number,
//! 2. upsert every observed row at that generation,
//! 3. delete the participant's rows still sitting at an older one.
//!
//! Upsert rather than delete-then-insert, so a row that survives a sweep keeps
//! its identity and `created_at`. All three steps run in one transaction: a
//! crash between them would otherwise leave a participant with a half-deleted
//! history that reads as "stopped watching".
//!
//! The same transaction records the link the read went through in
//! `media_server_signal_roster`. The watch gate counts a link as observed only
//! through that row, so a roster entry and the signals it vouches for are
//! committed together or not at all.
//!
//! # Provider neutrality
//!
//! Nothing here is Jellyfin-specific. `provider` is a stored column, so the
//! Emby and Plex adapters write through this same store unchanged.

use async_trait::async_trait;
use scryer_application::media_server_signals::{WatchAccount, WatchedEpisodeRow};
use scryer_application::{
    AppError, AppResult, AudiencePlay, AudienceRead, MediaServerSignalRepository, RemovedPlay,
    SignalRosterEntry, SignalRosterLink,
};
use scryer_domain::{
    MediaServerProvider, MediaServerSignalKind, MediaServerSignalSyncState, NewUserMediaSignal,
    UserMediaSignal,
};
use std::collections::{HashMap, HashSet};

use crate::media::titles::store::{
    on_disk_episode_exists, special_collection_predicate, title_catalog_dialect_for_datastore,
};
use crate::queries::sql_runtime::{SqlArg, SqlExec, SqlRow, SqlRuntime, StoreDatastore};

#[derive(Clone)]
pub struct MediaServerSignalStore {
    datastore: StoreDatastore,
}

impl MediaServerSignalStore {
    pub fn new(datastore: StoreDatastore) -> Self {
        Self { datastore }
    }
}

const SIGNAL_COLUMNS: &str = "id, connection_id, provider, external_user_id, scryer_user_id,
    provider_item_id, kind, scryer_title_id, scryer_episode_id, played, play_count,
    last_played_at, is_favorite, observed_at, sync_generation, created_at, updated_at";

const SIGNAL_INSERT_PREFIX: &str = "INSERT INTO media_server_user_media_signals
        (id, connection_id, provider, external_user_id, scryer_user_id, provider_item_id, kind,
         scryer_title_id, scryer_episode_id, played, play_count, last_played_at, is_favorite,
         observed_at, sync_generation, created_at, updated_at)";

/// The conflict target is the table's natural key. `id` and `created_at` are
/// deliberately absent from the update list: a row that survives a sweep is the
/// same observation, not a new one.
const SIGNAL_UPSERT_SUFFIX: &str =
    "ON CONFLICT (connection_id, external_user_id, provider_item_id) DO UPDATE SET
         provider = excluded.provider,
         scryer_user_id = excluded.scryer_user_id,
         kind = excluded.kind,
         scryer_title_id = excluded.scryer_title_id,
         scryer_episode_id = excluded.scryer_episode_id,
         played = excluded.played,
         play_count = excluded.play_count,
         last_played_at = excluded.last_played_at,
         is_favorite = excluded.is_favorite,
         observed_at = excluded.observed_at,
         sync_generation = excluded.sync_generation,
         updated_at = excluded.updated_at";

const SIGNAL_ROW_WIDTH: usize = 17;

const SYNC_STATE_COLUMNS: &str = "connection_id, provider, enabled, last_started_at,
    last_success_at, last_error, last_error_code, participant_count, signal_count, updated_at";

#[async_trait]
impl MediaServerSignalRepository for MediaServerSignalStore {
    async fn retain_connection_participants(
        &self,
        connection_id: &str,
        participants: &[(String, String)],
    ) -> AppResult<u64> {
        let mut args = vec![SqlArg::Text(connection_id.to_string())];
        let mut retired = String::new();
        if !participants.is_empty() {
            let predicates: Vec<_> = participants
                .iter()
                .map(|(external_id, user_id)| {
                    args.push(SqlArg::Text(external_id.clone()));
                    args.push(SqlArg::Text(user_id.clone()));
                    "(external_user_id = {} AND scryer_user_id = {})"
                })
                .collect();
            retired.push_str(" AND (scryer_user_id IS NULL OR NOT (");
            retired.push_str(&predicates.join(" OR "));
            retired.push_str("))");
        }
        let signals_sql = format!(
            "DELETE FROM media_server_user_media_signals WHERE connection_id = {{}}{retired}"
        );
        // A retired identity leaves the roster with its signals: the gate must
        // never observe a link through a read Scryer no longer holds.
        let roster_sql =
            format!("DELETE FROM media_server_signal_roster WHERE connection_id = {{}}{retired}");
        SqlRuntime::run_in_transaction(&self.datastore, "retain_signal_participants", move |tx| {
            let signals_sql = signals_sql.clone();
            let roster_sql = roster_sql.clone();
            let args = args.clone();
            Box::pin(async move {
                let removed = SqlRuntime::execute(SqlExec::Tx(tx), &signals_sql, &args).await?;
                SqlRuntime::execute(SqlExec::Tx(tx), &roster_sql, &args).await?;
                Ok(removed)
            })
        })
        .await
    }

    async fn replace_participant_signals(
        &self,
        connection_id: &str,
        external_user_id: &str,
        signals: &[NewUserMediaSignal],
        read_through: Option<&SignalRosterLink>,
    ) -> AppResult<u64> {
        let read_through = read_through.cloned();
        // A provider that lists one item twice would make the batched upsert
        // touch a row twice in one statement, which Postgres refuses outright.
        // Last write wins, matching what a per-row loop would have done.
        let mut seen = HashSet::new();
        let mut deduped: Vec<&NewUserMediaSignal> = Vec::with_capacity(signals.len());
        for signal in signals.iter().rev() {
            if seen.insert(signal.provider_item_id.clone()) {
                deduped.push(signal);
            }
        }
        deduped.reverse();

        let connection_id = connection_id.to_string();
        let external_user_id = external_user_id.to_string();
        let owned = deduped
            .into_iter()
            .cloned()
            .collect::<Vec<NewUserMediaSignal>>();

        SqlRuntime::run_in_transaction(
            &self.datastore,
            "replace_media_server_participant_signals",
            move |tx| {
                let connection_id = connection_id.clone();
                let external_user_id = external_user_id.clone();
                let owned = owned.clone();
                let read_through = read_through.clone();
                Box::pin(async move {
                    let participant_args = vec![
                        SqlArg::Text(connection_id.clone()),
                        SqlArg::Text(external_user_id.clone()),
                    ];

                    // Read inside the transaction: two sweeps of the same
                    // participant must not pick the same generation and leave
                    // each other's rows looking current.
                    let generation = SqlRuntime::fetch_optional(
                        SqlExec::Tx(tx),
                        "SELECT MAX(sync_generation) AS newest
                           FROM media_server_user_media_signals
                          WHERE connection_id = {} AND external_user_id = {}",
                        &participant_args,
                    )
                    .await?
                    .map(|row| row.opt_i64("newest"))
                    .transpose()?
                    .flatten()
                    .unwrap_or(0)
                        + 1;

                    let now = chrono::Utc::now();
                    let rows = owned
                        .iter()
                        .map(|signal| {
                            signal_args(&connection_id, &external_user_id, signal, generation, now)
                        })
                        .collect::<Vec<_>>();

                    SqlRuntime::execute_batch_insert(
                        tx,
                        SIGNAL_INSERT_PREFIX,
                        SIGNAL_ROW_WIDTH,
                        rows,
                        SIGNAL_UPSERT_SUFFIX,
                    )
                    .await?;

                    // Everything the sweep did not just write is gone. This is
                    // the step that makes "no longer played" expressible, and
                    // it is why an empty `signals` is a real write rather than
                    // a no-op.
                    let mut delete_args = participant_args.clone();
                    delete_args.push(SqlArg::I64(generation));
                    SqlRuntime::execute(
                        SqlExec::Tx(tx),
                        "DELETE FROM media_server_user_media_signals
                          WHERE connection_id = {} AND external_user_id = {}
                            AND sync_generation < {}",
                        &delete_args,
                    )
                    .await?;

                    let remaining = SqlRuntime::fetch_optional(
                        SqlExec::Tx(tx),
                        "SELECT COUNT(*) AS signal_count
                           FROM media_server_user_media_signals
                          WHERE connection_id = {} AND external_user_id = {}",
                        &participant_args,
                    )
                    .await?
                    .map(|row| row.i64("signal_count"))
                    .transpose()?
                    .unwrap_or(0);

                    // Last, so a roster entry is only ever committed with the
                    // swap it vouches for: if this write fails, the swap rolls
                    // back with it.
                    if let Some(link) = read_through {
                        SqlRuntime::execute(
                            SqlExec::Tx(tx),
                            "INSERT INTO media_server_signal_roster
                                 (connection_id, link_id, external_user_id, scryer_user_id,
                                  link_verified_at, sweep_started_at, read_at)
                             VALUES ({}, {}, {}, {}, {}, {}, {})
                             ON CONFLICT (connection_id, link_id) DO UPDATE SET
                                 external_user_id = excluded.external_user_id,
                                 scryer_user_id = excluded.scryer_user_id,
                                 link_verified_at = excluded.link_verified_at,
                                 sweep_started_at = excluded.sweep_started_at,
                                 read_at = excluded.read_at",
                            &[
                                SqlArg::Text(connection_id.clone()),
                                SqlArg::Text(link.link_id.clone()),
                                SqlArg::Text(external_user_id.clone()),
                                SqlArg::Text(link.scryer_user_id.clone()),
                                SqlArg::OptTimestamp(link.link_verified_at),
                                SqlArg::Timestamp(link.sweep_started_at),
                                SqlArg::Timestamp(now),
                            ],
                        )
                        .await?;
                    }

                    Ok(remaining.max(0) as u64)
                })
            },
        )
        .await
    }

    async fn movie_signals_for_titles(
        &self,
        title_ids: &[String],
    ) -> AppResult<HashMap<String, Vec<UserMediaSignal>>> {
        self.signals_by_title(title_ids, MediaServerSignalKind::Movie)
            .await
    }

    async fn episode_signals_for_titles(
        &self,
        title_ids: &[String],
    ) -> AppResult<HashMap<String, Vec<UserMediaSignal>>> {
        self.signals_by_title(title_ids, MediaServerSignalKind::Episode)
            .await
    }

    async fn signal_roster(&self) -> AppResult<Vec<SignalRosterEntry>> {
        SqlRuntime::fetch_all(
            self.datastore.read_exec(),
            "SELECT connection_id, link_id, external_user_id, scryer_user_id, link_verified_at,
                    sweep_started_at
               FROM media_server_signal_roster
              ORDER BY connection_id, link_id",
            &[],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(SignalRosterEntry {
                connection_id: row.text("connection_id")?,
                external_user_id: row.text("external_user_id")?,
                link: SignalRosterLink {
                    link_id: row.text("link_id")?,
                    scryer_user_id: row.text("scryer_user_id")?,
                    link_verified_at: row.opt_timestamp("link_verified_at")?,
                    sweep_started_at: row.timestamp("sweep_started_at")?,
                },
            })
        })
        .collect()
    }

    async fn replace_connection_audience(
        &self,
        connection_id: &str,
        plays: &[AudiencePlay],
        sweep_started_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> AppResult<u64> {
        // One row per account and item; a provider that lists a pair twice
        // keeps its last entry, as the participant swap does.
        let mut seen = HashSet::new();
        let mut deduped: Vec<AudiencePlay> = Vec::with_capacity(plays.len());
        for play in plays.iter().rev() {
            if seen.insert((
                play.external_account_id.clone(),
                play.provider_item_id.clone(),
            )) {
                deduped.push(play.clone());
            }
        }
        deduped.reverse();
        let connection_id = connection_id.to_string();
        SqlRuntime::run_in_transaction(
            &self.datastore,
            "replace_media_server_audience",
            move |tx| {
                let connection_id = connection_id.clone();
                let deduped = deduped.clone();
                Box::pin(async move {
                    let connection_args = vec![SqlArg::Text(connection_id.clone())];
                    // fork (P160): a sweep the server gave no names on keeps
                    // the names already known.
                    let mut names: HashMap<String, String> = HashMap::new();
                    for row in SqlRuntime::fetch_all(
                        SqlExec::Tx(tx),
                        "SELECT DISTINCT external_account_id, account_name
                           FROM media_server_audience_plays
                          WHERE connection_id = {} AND account_name IS NOT NULL",
                        &connection_args,
                    )
                    .await?
                    {
                        names.insert(row.text("external_account_id")?, row.text("account_name")?);
                    }
                    let read_at = chrono::Utc::now();
                    SqlRuntime::execute(
                        SqlExec::Tx(tx),
                        if sweep_started_at.is_some() {
                            "DELETE FROM media_server_audience_plays WHERE connection_id = {}"
                        } else {
                            "DELETE FROM media_server_audience_plays
                              WHERE connection_id = {} AND kind = 'episode'"
                        },
                        &connection_args,
                    )
                    .await?;
                    let rows = deduped
                        .iter()
                        .map(|play| {
                            vec![
                                SqlArg::Text(connection_id.clone()),
                                SqlArg::Text(play.external_account_id.clone()),
                                SqlArg::Text(play.provider_item_id.clone()),
                                SqlArg::Text(play.kind.as_storage_str().to_string()),
                                SqlArg::OptText(play.scryer_title_id.clone()),
                                SqlArg::OptText(play.scryer_episode_id.clone()),
                                SqlArg::I64(play.play_count),
                                SqlArg::OptTimestamp(play.last_played_at),
                                SqlArg::OptText(
                                    play.account_name
                                        .clone()
                                        .or_else(|| names.get(&play.external_account_id).cloned()),
                                ),
                                SqlArg::Timestamp(read_at),
                            ]
                        })
                        .collect::<Vec<_>>();
                    SqlRuntime::execute_batch_insert(
                        tx,
                        "INSERT INTO media_server_audience_plays
                             (connection_id, external_account_id, provider_item_id, kind,
                              scryer_title_id, scryer_episode_id, play_count, last_played_at,
                              account_name, read_at)",
                        10,
                        rows,
                        "",
                    )
                    .await?;
                    let count = deduped.len() as i64;
                    let Some(sweep_started_at) = sweep_started_at else {
                        return Ok(count.max(0) as u64);
                    };
                    SqlRuntime::execute(
                        SqlExec::Tx(tx),
                        "INSERT INTO media_server_audience_reads
                             (connection_id, sweep_started_at, read_at, play_count)
                         VALUES ({}, {}, {}, {})
                         ON CONFLICT (connection_id) DO UPDATE SET
                             sweep_started_at = excluded.sweep_started_at,
                             read_at = excluded.read_at,
                             play_count = excluded.play_count",
                        &[
                            SqlArg::Text(connection_id.clone()),
                            SqlArg::Timestamp(sweep_started_at),
                            SqlArg::Timestamp(read_at),
                            SqlArg::I64(count),
                        ],
                    )
                    .await?;
                    Ok(count.max(0) as u64)
                })
            },
        )
        .await
    }

    async fn replace_removed_plays(
        &self,
        connection_id: &str,
        plays: &[RemovedPlay],
    ) -> AppResult<()> {
        let connection_id = connection_id.to_string();
        let plays = plays.to_vec();
        SqlRuntime::run_in_transaction(
            &self.datastore,
            "replace_media_server_removed_plays",
            move |tx| {
                let connection_id = connection_id.clone();
                let plays = plays.clone();
                Box::pin(async move {
                    let connection = SqlArg::Text(connection_id.clone());
                    // As for the audience plays: a sweep without names keeps
                    // the known ones, here from either table.
                    let mut names: HashMap<String, String> = HashMap::new();
                    for row in SqlRuntime::fetch_all(
                        SqlExec::Tx(tx),
                        "SELECT external_account_id, account_name
                           FROM media_server_audience_plays
                          WHERE connection_id = {} AND account_name IS NOT NULL
                         UNION
                         SELECT external_account_id, account_name
                           FROM media_server_removed_plays
                          WHERE connection_id = {} AND account_name IS NOT NULL",
                        &[connection.clone(), connection.clone()],
                    )
                    .await?
                    {
                        names.insert(row.text("external_account_id")?, row.text("account_name")?);
                    }
                    SqlRuntime::execute(
                        SqlExec::Tx(tx),
                        "DELETE FROM media_server_removed_plays WHERE connection_id = {}",
                        &[connection],
                    )
                    .await?;
                    let read_at = chrono::Utc::now();
                    let rows = plays
                        .into_iter()
                        .map(|play| {
                            let name = play
                                .account_name
                                .or_else(|| names.get(&play.external_account_id).cloned());
                            vec![
                                SqlArg::Text(connection_id.clone()),
                                SqlArg::Text(play.external_account_id),
                                SqlArg::OptText(name),
                                SqlArg::Text(play.scryer_title_id),
                                SqlArg::Text(play.scryer_episode_id),
                                SqlArg::OptTimestamp(play.last_played_at),
                                SqlArg::Timestamp(read_at),
                            ]
                        })
                        .collect();
                    SqlRuntime::execute_batch_insert(
                        tx,
                        "INSERT INTO media_server_removed_plays
                             (connection_id, external_account_id, account_name,
                              scryer_title_id, scryer_episode_id, last_played_at, read_at)",
                        7,
                        rows,
                        "",
                    )
                    .await?;
                    Ok(())
                })
            },
        )
        .await
    }

    async fn audience_rows_read_at(
        &self,
    ) -> AppResult<HashMap<String, chrono::DateTime<chrono::Utc>>> {
        let mut read_at = HashMap::new();
        for row in SqlRuntime::fetch_all(
            self.datastore.read_exec(),
            "SELECT connection_id, MAX(read_at) AS read_at
               FROM media_server_audience_plays
              WHERE read_at IS NOT NULL
              GROUP BY connection_id
             UNION ALL
             SELECT connection_id, MAX(read_at) AS read_at
               FROM media_server_removed_plays
              GROUP BY connection_id",
            &[],
        )
        .await?
        {
            // The view answers from both, so it is as old as the older one.
            let at = row.timestamp("read_at")?;
            read_at
                .entry(row.text("connection_id")?)
                .and_modify(|kept: &mut chrono::DateTime<chrono::Utc>| *kept = at.min(*kept))
                .or_insert(at);
        }
        Ok(read_at)
    }

    async fn clear_audience_read(&self, connection_id: &str) -> AppResult<()> {
        let args = vec![SqlArg::Text(connection_id.to_string())];
        SqlRuntime::run_in_transaction(
            &self.datastore,
            "clear_media_server_audience_read",
            move |tx| {
                let args = args.clone();
                Box::pin(async move {
                    SqlRuntime::execute(
                        SqlExec::Tx(tx),
                        "DELETE FROM media_server_audience_reads WHERE connection_id = {}",
                        &args,
                    )
                    .await?;
                    Ok(())
                })
            },
        )
        .await
    }

    async fn audience_reads(&self) -> AppResult<Vec<AudienceRead>> {
        SqlRuntime::fetch_all(
            self.datastore.read_exec(),
            "SELECT connection_id, sweep_started_at, read_at, play_count
               FROM media_server_audience_reads
              ORDER BY connection_id",
            &[],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(AudienceRead {
                connection_id: row.text("connection_id")?,
                sweep_started_at: row.timestamp("sweep_started_at")?,
                read_at: row.timestamp("read_at")?,
                play_count: row.i64("play_count")?,
            })
        })
        .collect()
    }

    async fn audience_plays_for_titles(
        &self,
        title_ids: &[String],
    ) -> AppResult<HashMap<String, Vec<AudiencePlay>>> {
        if title_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let placeholders = title_ids
            .iter()
            .map(|_| "{}")
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT connection_id, external_account_id, provider_item_id, kind, scryer_title_id,
                    scryer_episode_id, play_count, last_played_at, account_name
               FROM media_server_audience_plays
              WHERE scryer_title_id IN ({placeholders})
              ORDER BY scryer_title_id, connection_id, external_account_id, provider_item_id"
        );
        let args: Vec<SqlArg> = title_ids.iter().cloned().map(SqlArg::Text).collect();
        let rows = SqlRuntime::fetch_all(self.datastore.read_exec(), &sql, &args).await?;
        let mut grouped: HashMap<String, Vec<AudiencePlay>> = HashMap::new();
        for row in rows.iter() {
            let kind = MediaServerSignalKind::parse_storage(&row.text("kind")?)
                .ok_or_else(|| AppError::Repository("invalid audience play kind".into()))?;
            let play = AudiencePlay {
                connection_id: row.text("connection_id")?,
                external_account_id: row.text("external_account_id")?,
                account_name: row.opt_text("account_name")?,
                provider_item_id: row.text("provider_item_id")?,
                kind,
                scryer_title_id: row.opt_text("scryer_title_id")?,
                scryer_episode_id: row.opt_text("scryer_episode_id")?,
                play_count: row.i64("play_count")?,
                last_played_at: row.opt_timestamp("last_played_at")?,
            };
            if let Some(title_id) = play.scryer_title_id.clone() {
                grouped.entry(title_id).or_default().push(play);
            }
        }
        Ok(grouped)
    }

    async fn watched_episodes_for_titles(
        &self,
        connection_ids: &[String],
        title_ids: &[String],
    ) -> AppResult<Vec<WatchedEpisodeRow>> {
        if connection_ids.is_empty() || title_ids.is_empty() {
            return Ok(Vec::new());
        }
        let special = special_collection_predicate("c");
        let on_disk =
            on_disk_episode_exists(title_catalog_dialect_for_datastore(&self.datastore), "e");
        let connections = vec!["{}"; connection_ids.len()].join(", ");
        let titles = vec!["{}"; title_ids.len()].join(", ");
        // fork (P165): filtered inside the union, where the indexes are.
        let plays = ["media_server_audience_plays", "media_server_removed_plays"]
            .map(|table| {
                format!(
                    "SELECT scryer_title_id, scryer_episode_id, external_account_id,
                            account_name, last_played_at
                       FROM {table}
                      WHERE connection_id IN ({connections}) AND scryer_title_id IN ({titles})"
                )
            })
            .join(" UNION ALL ");
        let sql = format!(
            "SELECT e.title_id, e.collection_id, e.id AS episode_id, {special} AS is_special,
                    {on_disk} AS on_disk, p.external_account_id, MAX(p.account_name) AS account_name,
                    MAX(p.last_played_at) AS last_played_at
               FROM episodes e
               JOIN collections c ON c.id = e.collection_id
               LEFT JOIN ({plays}) p
                 ON p.scryer_title_id = e.title_id
                AND p.scryer_episode_id = e.id
              WHERE e.title_id IN ({titles})
                AND (p.external_account_id IS NOT NULL OR {on_disk})
              GROUP BY e.title_id, e.collection_id, e.id, c.collection_type,
                       c.collection_index, p.external_account_id
              ORDER BY e.id, p.external_account_id"
        );
        let args: Vec<SqlArg> = connection_ids
            .iter()
            .chain(title_ids)
            .chain(connection_ids)
            .chain(title_ids)
            .chain(title_ids)
            .cloned()
            .map(SqlArg::Text)
            .collect();
        SqlRuntime::fetch_all(self.datastore.read_exec(), &sql, &args)
            .await?
            .iter()
            .map(|row| {
                let name = row.opt_text("account_name")?;
                Ok(WatchedEpisodeRow {
                    title_id: row.text("title_id")?,
                    collection_id: row.text("collection_id")?,
                    episode_id: row.text("episode_id")?,
                    is_special: row.bool("is_special")?,
                    on_disk: row.bool("on_disk")?,
                    account: row.opt_text("external_account_id")?.map(|id| WatchAccount {
                        external_account_id: id,
                        name,
                    }),
                    last_played_at: row.opt_timestamp("last_played_at")?,
                })
            })
            .collect()
    }

    async fn episode_audience_accounts(
        &self,
        connection_ids: &[String],
    ) -> AppResult<Vec<WatchAccount>> {
        if connection_ids.is_empty() {
            return Ok(Vec::new());
        }
        let connections = vec!["{}"; connection_ids.len()].join(", ");
        let sql = format!(
            "SELECT external_account_id, MAX(account_name) AS account_name
               FROM (SELECT external_account_id, account_name
                       FROM media_server_audience_plays
                      WHERE connection_id IN ({connections})
                        AND scryer_episode_id IS NOT NULL
                     UNION ALL
                     SELECT external_account_id, account_name
                       FROM media_server_removed_plays
                      WHERE connection_id IN ({connections})) plays
              GROUP BY external_account_id
              ORDER BY MAX(account_name), external_account_id"
        );
        let args: Vec<SqlArg> = connection_ids
            .iter()
            .chain(connection_ids)
            .cloned()
            .map(SqlArg::Text)
            .collect();
        SqlRuntime::fetch_all(self.datastore.read_exec(), &sql, &args)
            .await?
            .iter()
            .map(|row| {
                Ok(WatchAccount {
                    external_account_id: row.text("external_account_id")?,
                    name: row.opt_text("account_name")?,
                })
            })
            .collect()
    }

    async fn signal_sync_states(&self) -> AppResult<Vec<MediaServerSignalSyncState>> {
        let sql = format!(
            "SELECT {SYNC_STATE_COLUMNS}
               FROM media_server_signal_sync_state
              ORDER BY connection_id"
        );
        SqlRuntime::fetch_all(self.datastore.read_exec(), &sql, &[])
            .await?
            .iter()
            .map(row_to_sync_state)
            .collect()
    }

    async fn upsert_signal_sync_state(&self, state: &MediaServerSignalSyncState) -> AppResult<()> {
        let args = vec![
            SqlArg::Text(state.connection_id.clone()),
            SqlArg::Text(state.provider.as_str().to_string()),
            SqlArg::Bool(state.enabled),
            SqlArg::OptTimestamp(state.last_started_at),
            SqlArg::OptTimestamp(state.last_success_at),
            SqlArg::OptText(state.last_error.clone()),
            SqlArg::OptText(state.last_error_code.clone()),
            SqlArg::I64(state.participant_count),
            SqlArg::I64(state.signal_count),
            SqlArg::Timestamp(state.updated_at),
        ];
        SqlRuntime::run_in_transaction(
            &self.datastore,
            "upsert_media_server_signal_sync_state",
            move |tx| {
                let args = args.clone();
                Box::pin(async move {
                    SqlRuntime::execute(
                        SqlExec::Tx(tx),
                        "INSERT INTO media_server_signal_sync_state
                             (connection_id, provider, enabled, last_started_at, last_success_at,
                              last_error, last_error_code, participant_count, signal_count,
                              updated_at)
                         VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {})
                         ON CONFLICT (connection_id) DO UPDATE SET
                             provider = excluded.provider,
                             enabled = excluded.enabled,
                             last_started_at = excluded.last_started_at,
                             last_success_at = excluded.last_success_at,
                             last_error = excluded.last_error,
                             last_error_code = excluded.last_error_code,
                             participant_count = excluded.participant_count,
                             signal_count = excluded.signal_count,
                             updated_at = excluded.updated_at",
                        &args,
                    )
                    .await?;
                    Ok(())
                })
            },
        )
        .await
    }
}

impl MediaServerSignalStore {
    /// Both batched reads are the same query with a different `kind`, grouped
    /// by the title that owns the observation. A title with no rows is simply
    /// absent from the map: an empty vector would claim "asked and nobody
    /// watched it", which is not what a missing row means.
    async fn signals_by_title(
        &self,
        title_ids: &[String],
        kind: MediaServerSignalKind,
    ) -> AppResult<HashMap<String, Vec<UserMediaSignal>>> {
        if title_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let placeholders = title_ids
            .iter()
            .map(|_| "{}")
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {SIGNAL_COLUMNS}
               FROM media_server_user_media_signals
              WHERE kind = {{}}
                AND scryer_title_id IN ({placeholders})
              ORDER BY scryer_title_id, external_user_id, provider_item_id"
        );
        let mut args = vec![SqlArg::Text(kind.as_storage_str().to_string())];
        args.extend(title_ids.iter().cloned().map(SqlArg::Text));

        let rows = SqlRuntime::fetch_all(self.datastore.read_exec(), &sql, &args).await?;
        let mut grouped: HashMap<String, Vec<UserMediaSignal>> = HashMap::new();
        for row in rows.iter() {
            let signal = row_to_signal(row)?;
            // The `IN` clause already excludes NULLs; the guard is here so an
            // unmapped row can never be filed under an empty title id.
            if let Some(title_id) = signal.scryer_title_id.clone() {
                grouped.entry(title_id).or_default().push(signal);
            }
        }
        Ok(grouped)
    }
}

fn signal_args(
    connection_id: &str,
    external_user_id: &str,
    signal: &NewUserMediaSignal,
    generation: i64,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<SqlArg> {
    vec![
        SqlArg::Text(scryer_domain::Id::new().0),
        SqlArg::Text(connection_id.to_string()),
        SqlArg::Text(signal.provider.as_str().to_string()),
        SqlArg::Text(external_user_id.to_string()),
        SqlArg::OptText(signal.scryer_user_id.clone()),
        SqlArg::Text(signal.provider_item_id.clone()),
        SqlArg::Text(signal.kind.as_storage_str().to_string()),
        SqlArg::OptText(signal.scryer_title_id.clone()),
        SqlArg::OptText(signal.scryer_episode_id.clone()),
        SqlArg::Bool(signal.played),
        SqlArg::I64(signal.play_count),
        SqlArg::OptTimestamp(signal.last_played_at),
        SqlArg::Bool(signal.is_favorite),
        SqlArg::Timestamp(signal.observed_at),
        SqlArg::I64(generation),
        SqlArg::Timestamp(now),
        SqlArg::Timestamp(now),
    ]
}

fn row_to_signal(row: &SqlRow) -> AppResult<UserMediaSignal> {
    let provider = MediaServerProvider::parse(&row.text("provider")?)
        .ok_or_else(|| AppError::Repository("invalid media server signal provider".into()))?;
    let kind = MediaServerSignalKind::parse_storage(&row.text("kind")?)
        .ok_or_else(|| AppError::Repository("invalid media server signal kind".into()))?;
    Ok(UserMediaSignal {
        id: row.text("id")?,
        connection_id: row.text("connection_id")?,
        provider,
        external_user_id: row.text("external_user_id")?,
        scryer_user_id: row.opt_text("scryer_user_id")?,
        provider_item_id: row.text("provider_item_id")?,
        kind,
        scryer_title_id: row.opt_text("scryer_title_id")?,
        scryer_episode_id: row.opt_text("scryer_episode_id")?,
        played: row.bool("played")?,
        play_count: row.i64("play_count")?,
        last_played_at: row.opt_timestamp("last_played_at")?,
        is_favorite: row.bool("is_favorite")?,
        observed_at: row.timestamp("observed_at")?,
        sync_generation: row.i64("sync_generation")?,
        created_at: row.timestamp("created_at")?,
        updated_at: row.timestamp("updated_at")?,
    })
}

fn row_to_sync_state(row: &SqlRow) -> AppResult<MediaServerSignalSyncState> {
    let provider = MediaServerProvider::parse(&row.text("provider")?)
        .ok_or_else(|| AppError::Repository("invalid media server signal provider".into()))?;
    Ok(MediaServerSignalSyncState {
        connection_id: row.text("connection_id")?,
        provider,
        enabled: row.bool("enabled")?,
        last_started_at: row.opt_timestamp("last_started_at")?,
        last_success_at: row.opt_timestamp("last_success_at")?,
        last_error: row.opt_text("last_error")?,
        last_error_code: row.opt_text("last_error_code")?,
        participant_count: row.i64("participant_count")?,
        signal_count: row.i64("signal_count")?,
        updated_at: row.timestamp("updated_at")?,
    })
}
