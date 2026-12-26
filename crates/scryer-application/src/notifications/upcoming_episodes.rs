//! fork (P166): the daily "airs soon" alert for monitored episodes.
//!
//! What was announced is remembered per channel, in the receipts table the
//! import-space alerts use, and only after the channel took the message.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use scryer_domain::{
    AppPermission, CalendarEpisode, NotificationEventType, NotificationSubscription,
    NotificationTargetKind, User,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use super::dispatcher::{base_notification_payload, matches_scope};
use crate::scripts::schedule::{parse_local_time_of_day, resolve_scheduled_time_in};
use crate::{
    AppError, AppResult, AppUseCase, JobKey, JobRunRecord, JobRunStatus, JobTriggerSource,
    PluginFailureReason,
};

pub const UPCOMING_EPISODE_SETTINGS_KEY: &str = "notifications.upcoming_episodes";
const MAX_DAYS_AHEAD: i32 = 14;
const OVERVIEW_MAX_CHARS: usize = 150;
const TICK: std::time::Duration = std::time::Duration::from_secs(60);
/// "Run now" beside the daily run would send what the other has not yet marked.
static ANNOUNCING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpcomingEpisodeSettings {
    /// `HH:MM` in `time_zone`.
    pub daily_time_local: String,
    /// 0 is only today.
    pub days_ahead: i32,
    /// IANA name. Explicit, because a container's own zone is usually UTC.
    pub time_zone: String,
}

impl Default for UpcomingEpisodeSettings {
    fn default() -> Self {
        Self {
            daily_time_local: "09:00".to_string(),
            days_ahead: 2,
            time_zone: "UTC".to_string(),
        }
    }
}

impl UpcomingEpisodeSettings {
    fn check(&self) -> AppResult<()> {
        parse_local_time_of_day(&self.daily_time_local)
            .map_err(crate::scripts::schedule::ScheduleError::into_app_error)?;
        self.zone()?;
        if !(0..=MAX_DAYS_AHEAD).contains(&self.days_ahead) {
            return Err(invalid(format!(
                "days ahead must be between 0 and {MAX_DAYS_AHEAD}"
            )));
        }
        Ok(())
    }

    fn zone(&self) -> AppResult<chrono_tz::Tz> {
        self.time_zone
            .parse()
            .map_err(|_| invalid(format!("unknown time zone '{}'", self.time_zone)))
    }

    /// When the alerts of the local day that is `days` after `now` go out.
    fn send_at(&self, now: DateTime<Utc>, days: i64) -> AppResult<DateTime<Utc>> {
        let zone = self.zone()?;
        let (hour, minute) = parse_local_time_of_day(&self.daily_time_local)
            .map_err(crate::scripts::schedule::ScheduleError::into_app_error)?;
        let date = now.with_timezone(&zone).date_naive() + TimeDelta::days(days);
        resolve_scheduled_time_in(&zone, date, hour, minute)
            .map(|at| at.with_timezone(&Utc))
            .ok_or_else(|| invalid("the send time does not exist on this day".to_string()))
    }
}

fn invalid(message: String) -> AppError {
    AppError::validation_refused(crate::error_reasons::scripts::SCHEDULE_INVALID, message)
}

/// Whether today's run is still owed: not before `send_at`, once a day, again
/// for somebody who subscribed after it, and again after an hour when a send
/// failed in a way that may pass. `send_at` is today's, so a run missed
/// yesterday is never made up for at night.
fn run_is_due(
    send_at: DateTime<Utc>,
    now: DateTime<Utc>,
    last_run: Option<&JobRunRecord>,
    newest_subscription: DateTime<Utc>,
) -> bool {
    now >= send_at
        && last_run.is_none_or(|run| {
            run.started_at < send_at
                || run.started_at < newest_subscription
                || (run.status != JobRunStatus::Completed
                    && now - run.started_at >= TimeDelta::hours(1))
        })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpcomingEpisodeReport {
    pub messages_sent: usize,
    /// What went wrong, by channel, for the job's summary.
    pub failures: Vec<String>,
    /// Whether one of the failures may pass by itself.
    pub try_again: bool,
}

/// A bad token, a blocked bot or a wrong chat stays wrong until somebody fixes it.
fn is_permanent(error: &AppError) -> bool {
    error.plugin_failure().is_some_and(|failure| {
        matches!(
            failure.reason,
            PluginFailureReason::InvalidConfig
                | PluginFailureReason::AuthFailed
                | PluginFailureReason::Unsupported
                | PluginFailureReason::Permanent
                | PluginFailureReason::PluginCode(_)
        )
    })
}

/// Title and text for the episodes of one season that air on one day.
// ponytail: a list past Telegram's 4,096 characters loses its end; split it
// here if a season ever drops that many episodes at once.
fn message(
    air_date: NaiveDate,
    today: NaiveDate,
    episodes: &[CalendarEpisode],
    overview: Option<&str>,
) -> (String, String) {
    let day = match (air_date - today).num_days() {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        days => format!("in {days} days"),
    };
    let what = match episodes.len() {
        1 => "new episode".to_string(),
        count => format!("{count} new episodes"),
    };
    let mut text = air_date.format("%A, %-d %B").to_string();
    for episode in episodes {
        text.push('\n');
        text.push_str(&episode_label(episode));
    }
    if let Some(overview) = overview.map(str::trim).filter(|text| !text.is_empty()) {
        text.push('\n');
        text.push_str(&shorten(overview));
    }
    (format!("{}: {what} {day}", episodes[0].title_name), text)
}

fn episode_label(episode: &CalendarEpisode) -> String {
    let number = episode.episode_number.as_deref().unwrap_or("?");
    let mut label = match episode.season_number.as_deref() {
        Some("0") => format!("Special {number}"),
        Some(season) => format!("Season {season}, Episode {number}"),
        None => format!("Episode {number}"),
    };
    if let Some(title) = episode.episode_title.as_deref().map(str::trim)
        && !title.is_empty()
    {
        label.push_str(": ");
        label.push_str(title);
    }
    label
}

fn shorten(text: &str) -> String {
    if text.chars().count() <= OVERVIEW_MAX_CHARS {
        return text.to_string();
    }
    let cut: String = text.chars().take(OVERVIEW_MAX_CHARS - 1).collect();
    let cut = cut
        .rsplit_once(char::is_whitespace)
        .map_or(cut.as_str(), |(words, _)| words);
    format!("{}…", cut.trim_end())
}

/// Names the episode by its number, so neither a moved air date nor a metadata
/// refresh that recreates the row makes it a new one.
fn receipt_id(episode: &CalendarEpisode) -> String {
    match (&episode.season_number, &episode.episode_number) {
        (Some(season), Some(number)) => {
            format!("upcoming_episode:{}:{season}:{number}", episode.title_id)
        }
        _ => format!("upcoming_episode:{}", episode.id),
    }
}

/// Episodes of one season that air on one day go in one message.
fn group_episodes(episodes: Vec<CalendarEpisode>) -> Vec<(NaiveDate, Vec<CalendarEpisode>)> {
    let mut groups: BTreeMap<_, Vec<CalendarEpisode>> = BTreeMap::new();
    for episode in episodes {
        let Some(air_date) = episode
            .air_date
            .as_deref()
            .and_then(|date| date.get(..10))
            .and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
        else {
            continue;
        };
        let key = (
            air_date,
            episode.title_name.clone(),
            episode.title_id.clone(),
            episode.season_number.clone(),
        );
        groups.entry(key).or_default().push(episode);
    }
    groups
        .into_iter()
        .map(|((air_date, ..), mut episodes)| {
            episodes.sort_by_key(|episode| {
                episode
                    .episode_number
                    .as_deref()
                    .and_then(|number| number.parse::<u32>().ok())
            });
            (air_date, episodes)
        })
        .collect()
}

impl AppUseCase {
    async fn load_upcoming_episode_settings(&self) -> AppResult<Option<UpcomingEpisodeSettings>> {
        Ok(self
            .read_setting_json_value::<Option<_>>(UPCOMING_EPISODE_SETTINGS_KEY, None)
            .await?
            .flatten())
    }

    /// `None` until somebody saves them; the defaults apply until then.
    pub async fn upcoming_episode_settings(
        &self,
        actor: &User,
    ) -> AppResult<Option<UpcomingEpisodeSettings>> {
        self.require_app_permission(actor, AppPermission::ManageSystemSettings)
            .await?;
        self.load_upcoming_episode_settings().await
    }

    pub async fn update_upcoming_episode_settings(
        &self,
        actor: &User,
        settings: UpcomingEpisodeSettings,
    ) -> AppResult<UpcomingEpisodeSettings> {
        self.require_app_permission(actor, AppPermission::ManageSystemSettings)
            .await?;
        settings.check()?;
        self.upsert_system_setting_json(
            UPCOMING_EPISODE_SETTINGS_KEY,
            &settings,
            Some(actor.id.clone()),
        )
        .await?;
        self.emit_settings_saved(
            actor,
            "upcoming_episode_settings",
            None,
            vec![UPCOMING_EPISODE_SETTINGS_KEY.to_string()],
        )
        .await;
        Ok(settings)
    }

    /// One look at the clock: runs the job when today's run is owed and
    /// somebody would get it.
    pub async fn tick_upcoming_episode_alerts(&self, now: DateTime<Utc>) -> AppResult<()> {
        let settings = self
            .load_upcoming_episode_settings()
            .await?
            .unwrap_or_default();
        let send_at = settings.send_at(now, 0)?;
        let next = if now < send_at {
            send_at
        } else {
            settings.send_at(now, 1)?
        };
        self.advertise_job_next_run_at(JobKey::UpcomingEpisodeAlerts, next)
            .await;
        if now < send_at {
            return Ok(());
        }
        let subscriptions = self.upcoming_episode_subscriptions().await?;
        let Some(newest_subscription) = subscriptions
            .values()
            .flatten()
            .map(|subscription| subscription.updated_at)
            .max()
        else {
            return Ok(());
        };
        let runs = self
            .services
            .events
            .job_runs
            .list_job_runs(Some(JobKey::UpcomingEpisodeAlerts), 1)
            .await?;
        if !run_is_due(send_at, now, runs.first(), newest_subscription) {
            return Ok(());
        }
        self.run_scheduled_job_now(
            JobKey::UpcomingEpisodeAlerts,
            JobTriggerSource::ScheduledDaily,
        )
        .await
    }

    /// Enabled subscriptions by channel, so a channel subscribed twice (two
    /// titles, say) still gets an episode once.
    async fn upcoming_episode_subscriptions(
        &self,
    ) -> AppResult<BTreeMap<String, Vec<NotificationSubscription>>> {
        let mut by_channel: BTreeMap<String, Vec<NotificationSubscription>> = BTreeMap::new();
        for subscription in self
            .notification_subscriptions_repo()?
            .list_subscriptions_for_event(NotificationEventType::UpcomingEpisode)
            .await?
        {
            // A media server refreshes files; it has nothing to do with this.
            if subscription.is_enabled
                && subscription.target_kind == NotificationTargetKind::PluginChannel
            {
                by_channel
                    .entry(subscription.target_id.clone())
                    .or_default()
                    .push(subscription);
            }
        }
        Ok(by_channel)
    }

    /// The job body. One channel failing neither stops nor repeats another.
    pub async fn announce_upcoming_episodes(
        &self,
        now: DateTime<Utc>,
    ) -> AppResult<UpcomingEpisodeReport> {
        let _one_at_a_time = ANNOUNCING.lock().await;
        let mut report = UpcomingEpisodeReport::default();
        let subscriptions = self.upcoming_episode_subscriptions().await?;
        if subscriptions.is_empty() {
            return Ok(report);
        }
        let settings = self
            .load_upcoming_episode_settings()
            .await?
            .unwrap_or_default();
        let today = now.with_timezone(&settings.zone()?).date_naive();
        let episodes = self
            .upcoming_episodes(
                today,
                today + TimeDelta::days(i64::from(settings.days_ahead)),
            )
            .await?;
        if episodes.is_empty() {
            return Ok(report);
        }

        for (channel_id, subscriptions) in subscriptions {
            let receipt_target = format!(
                "{}:{channel_id}",
                NotificationTargetKind::PluginChannel.as_str()
            );
            let mut wanted = Vec::new();
            for episode in &episodes {
                let in_scope = subscriptions.iter().any(|subscription| {
                    matches_scope(
                        &subscription.scope,
                        subscription.scope_id.as_deref(),
                        Some(&episode.title_id),
                        Some(&episode.title_facet),
                    )
                });
                if in_scope
                    && !self
                        .services
                        .events
                        .domain_events
                        .import_space_notification_delivered(&receipt_id(episode), &receipt_target)
                        .await?
                {
                    wanted.push(episode.clone());
                }
            }
            if wanted.is_empty() {
                continue;
            }
            let channel = match self
                .notification_channels_repo()?
                .get_channel(&channel_id)
                .await
            {
                Ok(Some(channel)) if channel.is_enabled => channel,
                Ok(_) => continue,
                Err(error) => {
                    warn!(channel_id, error = %error, "upcoming-episode channel could not be read");
                    report.failures.push(format!("{channel_id}: {error}"));
                    report.try_again = true;
                    continue;
                }
            };
            let Some(client) = self
                .services
                .notifications
                .notification_provider()
                .and_then(|provider| provider.client_for_channel(&channel))
            else {
                warn!(channel_id, "upcoming-episode channel is not usable");
                report.failures.push(format!(
                    "{}: the channel's settings are incomplete or its plugin is missing",
                    channel.name
                ));
                continue;
            };
            for (air_date, group) in group_episodes(wanted) {
                // The calendar row falls back to the series overview.
                let own_overview = match group.as_slice() {
                    [episode] => self
                        .services
                        .catalog
                        .shows
                        .get_episode_by_id(&episode.id)
                        .await?
                        .and_then(|episode| episode.overview),
                    _ => None,
                };
                let (title, text) = message(air_date, today, &group, own_overview.as_deref());
                let payload = base_notification_payload(
                    NotificationEventType::UpcomingEpisode,
                    title,
                    text,
                    None,
                    &[],
                    &[],
                );
                if let Err(error) = client.send_notification(&payload).await {
                    warn!(channel_id, error = %error, "upcoming-episode alert failed");
                    report.failures.push(format!("{}: {error}", channel.name));
                    report.try_again |= !is_permanent(&error);
                    // The channel's other messages would most likely fail too.
                    break;
                }
                report.messages_sent += 1;
                for episode in &group {
                    if let Err(error) = self
                        .services
                        .events
                        .domain_events
                        .mark_import_space_notification_delivered(
                            &receipt_id(episode),
                            &receipt_target,
                        )
                        .await
                    {
                        // Not a reason to try again: that would repeat a message
                        // that arrived every hour instead of once tomorrow.
                        warn!(channel_id, error = %error, "sent upcoming-episode alert not recorded");
                        report.failures.push(format!(
                            "{}: sent, but not remembered: {error}",
                            channel.name
                        ));
                    }
                }
            }
        }
        Ok(report)
    }

    /// The calendar's episodes from `start` to `end` that are monitored (the
    /// calendar shows every one of those) and have no file yet.
    async fn upcoming_episodes(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> AppResult<Vec<CalendarEpisode>> {
        let libraries: Vec<String> = self
            .services
            .catalog
            .libraries
            .list(None)
            .await?
            .into_iter()
            .map(|library| library.id)
            .collect();
        let mut episodes = self
            .services
            .catalog
            .shows
            .list_episodes_in_date_range(&start.to_string(), &end.to_string(), &libraries)
            .await?;
        episodes.retain(|episode| episode.monitored);

        let mut by_title: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for episode in &episodes {
            by_title
                .entry(episode.title_id.clone())
                .or_default()
                .push(episode.id.clone());
        }
        let on_disk: HashSet<String> = self
            .services
            .library
            .media_files
            .list_live_media_files_for_titles_episode_ids(&by_title.into_iter().collect::<Vec<_>>())
            .await?
            .into_iter()
            .flat_map(|(_, files)| files)
            .flat_map(|file| file.episode_ids)
            .collect();
        episodes.retain(|episode| !on_disk.contains(&episode.id));
        Ok(episodes)
    }
}

/// Looks at the clock every minute, first at start-up. The clock is compared
/// each time instead of sleeping until the send time, so a changed setting, a
/// restart and a suspended host all need no special handling.
pub async fn start_upcoming_episode_alert_scheduler(app: AppUseCase, token: CancellationToken) {
    info!("upcoming-episode alert scheduler started");
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = token.cancelled() => return,
            _ = ticks.tick() => {
                if let Err(error) = app.tick_upcoming_episode_alerts(Utc::now()).await {
                    warn!(error = %error, "upcoming-episode alert check failed");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> DateTime<Utc> {
        value.parse().expect("instant")
    }

    fn settings(time_zone: &str) -> UpcomingEpisodeSettings {
        UpcomingEpisodeSettings {
            time_zone: time_zone.to_string(),
            ..Default::default()
        }
    }

    fn run(status: JobRunStatus, started_at: &str) -> JobRunRecord {
        let started_at = at(started_at);
        JobRunRecord {
            id: "run".to_string(),
            job_key: JobKey::UpcomingEpisodeAlerts,
            operation_type: JobKey::UpcomingEpisodeAlerts.as_str().to_string(),
            status,
            trigger_source: JobTriggerSource::ScheduledDaily,
            actor_user_id: None,
            progress_json: None,
            summary_json: None,
            summary_text: None,
            error_text: None,
            started_at,
            completed_at: None,
            created_at: started_at,
            updated_at: started_at,
        }
    }

    #[test]
    fn a_missed_run_is_caught_up_the_same_local_day_and_never_early() {
        // 09:00 in Auckland (UTC+13 in January) is 20:00 UTC of the day before.
        let settings = settings("Pacific/Auckland");
        let yesterday = run(JobRunStatus::Completed, "2026-01-08T20:00:10Z");
        let due = |now: &str, last: &JobRunRecord| {
            let now = at(now);
            run_is_due(
                settings.send_at(now, 0).expect("send time"),
                now,
                Some(last),
                at("2026-01-01T00:00:00Z"),
            )
        };
        assert!(!due("2026-01-09T19:59:59Z", &yesterday), "08:59 is early");
        assert!(due("2026-01-09T20:00:00Z", &yesterday), "09:00");
        assert!(due("2026-01-10T10:30:00Z", &yesterday), "23:30, caught up");
        // Past local midnight the missed day is gone until the next 09:00.
        assert!(!due("2026-01-10T11:30:00Z", &yesterday), "00:30 is night");
    }

    #[test]
    fn a_day_gets_one_complete_run_unless_a_send_failed_or_somebody_subscribed() {
        let send_at = at("2026-01-09T09:00:00Z");
        let due = |now: &str, status, newest_subscription: &str| {
            let last = run(status, "2026-01-09T09:00:10Z");
            run_is_due(send_at, at(now), Some(&last), at(newest_subscription))
        };
        let old = "2026-01-01T00:00:00Z";
        assert!(!due("2026-01-09T20:00:00Z", JobRunStatus::Completed, old));
        for status in [JobRunStatus::Warning, JobRunStatus::Failed] {
            assert!(!due("2026-01-09T09:30:00Z", status, old));
            assert!(due("2026-01-09T10:00:10Z", status, old));
        }
        assert!(due(
            "2026-01-09T14:01:00Z",
            JobRunStatus::Completed,
            "2026-01-09T14:00:30Z"
        ));
        assert!(run_is_due(send_at, send_at, None, at(old)), "the first run");
    }

    #[test]
    fn the_send_time_follows_the_wall_clock_across_dst_changes() {
        let berlin = settings("Europe/Berlin");
        for (now, days, expected) in [
            // Clocks go forward on 2026-03-29 and back on 2026-10-25.
            ("2026-03-28T12:00:00Z", 0, "2026-03-28T08:00:00Z"),
            ("2026-03-28T12:00:00Z", 1, "2026-03-29T07:00:00Z"),
            ("2026-10-24T12:00:00Z", 0, "2026-10-24T07:00:00Z"),
            ("2026-10-24T12:00:00Z", 1, "2026-10-25T08:00:00Z"),
        ] {
            assert_eq!(berlin.send_at(at(now), days).expect("time"), at(expected));
        }
    }

    #[test]
    fn settings_are_checked() {
        let valid = UpcomingEpisodeSettings {
            daily_time_local: "07:05".to_string(),
            days_ahead: 14,
            time_zone: "Europe/Berlin".to_string(),
        };
        valid.check().expect("valid");
        for refused in [
            UpcomingEpisodeSettings {
                daily_time_local: "24:00".to_string(),
                ..valid.clone()
            },
            UpcomingEpisodeSettings {
                days_ahead: 15,
                ..valid.clone()
            },
            UpcomingEpisodeSettings {
                days_ahead: -1,
                ..valid.clone()
            },
            UpcomingEpisodeSettings {
                time_zone: "Mars/Olympus".to_string(),
                ..valid.clone()
            },
        ] {
            assert!(refused.check().is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_long_overview_is_cut_between_words_and_characters() {
        let short = shorten(&"żółw ".repeat(100));
        assert!(short.chars().count() <= OVERVIEW_MAX_CHARS);
        assert!(short.ends_with("żółw…"), "{short}");
        // No space to cut at, and no byte boundary at the limit either.
        assert_eq!(
            shorten(&"é".repeat(200)).chars().count(),
            OVERVIEW_MAX_CHARS
        );
        assert_eq!(shorten("brief"), "brief");
    }
}
