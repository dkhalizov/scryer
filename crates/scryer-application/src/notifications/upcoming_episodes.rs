//! fork (P166): the daily "airs soon" alert for monitored episodes.
//!
//! What was announced is remembered per channel, in the receipts table the
//! import-space alerts use, and only after the channel took the message.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use scryer_domain::{
    AppPermission, CalendarEpisode, MediaFacet, NotificationEventType, NotificationSubscription,
    NotificationTargetKind, User,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use super::dispatcher::{base_notification_payload, matches_scope};
use crate::ports::NotificationClient;
use crate::scripts::schedule::{parse_local_time_of_day, resolve_scheduled_time_in};
use crate::{
    AppError, AppResult, AppUseCase, JobKey, JobRunRecord, JobRunStatus, JobTriggerSource,
};

pub const UPCOMING_EPISODE_SETTINGS_KEY: &str = "notifications.upcoming_episodes";
const MAX_DAYS_AHEAD: i32 = 14;
const OVERVIEW_MAX_CHARS: usize = 150;
/// Above this the overviews are left out, so the episode list itself fits.
const MESSAGE_MAX_CHARS: usize = 3500;
const TICK: std::time::Duration = std::time::Duration::from_secs(60);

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
    fn validated(self) -> AppResult<Self> {
        let (hour, minute) = parse_local_time_of_day(&self.daily_time_local)
            .map_err(crate::scripts::schedule::ScheduleError::into_app_error)?;
        if !(0..=MAX_DAYS_AHEAD).contains(&self.days_ahead) {
            return Err(invalid(format!(
                "days ahead must be between 0 and {MAX_DAYS_AHEAD}"
            )));
        }
        let time_zone = self.zone()?.name().to_string();
        Ok(Self {
            daily_time_local: format!("{hour:02}:{minute:02}"),
            days_ahead: self.days_ahead,
            time_zone,
        })
    }

    fn zone(&self) -> AppResult<chrono_tz::Tz> {
        self.time_zone
            .trim()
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

/// Whether today's run is still owed: not before `send_at`, once a day, and
/// again after an hour when a run did not reach everyone. `send_at` is today's,
/// so a run missed yesterday is never made up for at night.
fn run_is_due(send_at: DateTime<Utc>, now: DateTime<Utc>, last_run: Option<&JobRunRecord>) -> bool {
    now >= send_at
        && last_run.is_none_or(|run| {
            run.started_at < send_at
                || (run.status != JobRunStatus::Completed
                    && now - run.started_at >= TimeDelta::hours(1))
        })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpcomingEpisodeReport {
    pub messages_sent: usize,
    pub messages_failed: usize,
}

/// The episodes of one season that air on one day.
struct EpisodeGroup {
    air_date: NaiveDate,
    episodes: Vec<CalendarEpisode>,
}

impl EpisodeGroup {
    fn title(&self) -> String {
        let name = &self.episodes[0].title_name;
        match self.episodes.len() {
            1 => format!("New episode: {name}"),
            count => format!("{count} new episodes: {name}"),
        }
    }

    fn message(&self, today: NaiveDate) -> String {
        let full = self.lines(today, true);
        if full.chars().count() <= MESSAGE_MAX_CHARS {
            return full;
        }
        self.lines(today, false)
    }

    fn lines(&self, today: NaiveDate, with_overviews: bool) -> String {
        let day = match (self.air_date - today).num_days() {
            0 => "today".to_string(),
            1 => "tomorrow".to_string(),
            days => format!("in {days} days"),
        };
        let mut text = format!("Airs {day}: {}", self.air_date.format("%A, %-d %B %Y"));
        let mut last_overview = None;
        for episode in &self.episodes {
            text.push_str("\n\n");
            text.push_str(&episode_label(episode));
            // An episode without its own overview carries the series one.
            let overview = episode.overview.as_deref().map(str::trim);
            if with_overviews
                && overview != last_overview
                && let Some(overview) = overview.filter(|overview| !overview.is_empty())
            {
                text.push('\n');
                text.push_str(&shorten(overview));
            }
            last_overview = overview;
        }
        text
    }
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

fn group_episodes(episodes: Vec<CalendarEpisode>) -> Vec<EpisodeGroup> {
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
            EpisodeGroup { air_date, episodes }
        })
        .collect()
}

impl AppUseCase {
    async fn load_upcoming_episode_settings(&self) -> AppResult<UpcomingEpisodeSettings> {
        Ok(self
            .read_setting_json_value::<Option<_>>(UPCOMING_EPISODE_SETTINGS_KEY, None)
            .await?
            .flatten()
            .unwrap_or_default())
    }

    pub async fn upcoming_episode_settings(
        &self,
        actor: &User,
    ) -> AppResult<UpcomingEpisodeSettings> {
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
        let settings = settings.validated()?;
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
        let settings = self.load_upcoming_episode_settings().await?;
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
        let runs = self
            .services
            .events
            .job_runs
            .list_job_runs(Some(JobKey::UpcomingEpisodeAlerts), 1)
            .await?;
        if !run_is_due(send_at, now, runs.first())
            || self.upcoming_episode_subscriptions().await?.is_empty()
        {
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
        let mut report = UpcomingEpisodeReport::default();
        let subscriptions = self.upcoming_episode_subscriptions().await?;
        if subscriptions.is_empty() {
            return Ok(report);
        }
        let settings = self.load_upcoming_episode_settings().await?;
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
            let groups = group_episodes(wanted);
            let client = match self.upcoming_episode_client(&channel_id).await {
                Ok(Some(client)) => client,
                Ok(None) => continue,
                Err(error) => {
                    warn!(channel_id, error = %error, "upcoming-episode channel is not usable");
                    report.messages_failed += groups.len();
                    continue;
                }
            };
            for group in groups {
                let episode_ids: Vec<String> = group
                    .episodes
                    .iter()
                    .map(|episode| episode.id.clone())
                    .collect();
                let payload = base_notification_payload(
                    NotificationEventType::UpcomingEpisode,
                    group.title(),
                    group.message(today),
                    None,
                    &episode_ids,
                    &[],
                );
                if let Err(error) = client.send_notification(&payload).await {
                    warn!(channel_id, error = %error, "upcoming-episode alert failed");
                    report.messages_failed += 1;
                    continue;
                }
                report.messages_sent += 1;
                for episode in &group.episodes {
                    self.services
                        .events
                        .domain_events
                        .mark_import_space_notification_delivered(
                            &receipt_id(episode),
                            &receipt_target,
                        )
                        .await?;
                }
            }
        }
        Ok(report)
    }

    /// The channel's client; `None` when the channel is switched off or gone.
    async fn upcoming_episode_client(
        &self,
        channel_id: &str,
    ) -> AppResult<Option<Arc<dyn NotificationClient>>> {
        let Some(channel) = self
            .notification_channels_repo()?
            .get_channel(channel_id)
            .await?
            .filter(|channel| channel.is_enabled)
        else {
            return Ok(None);
        };
        self.services
            .notifications
            .notification_provider()
            .and_then(|provider| provider.client_for_channel(&channel))
            .map(Some)
            .ok_or_else(|| {
                AppError::Repository(format!(
                    "no notification plugin for channel type '{}'",
                    channel.channel_type.as_str()
                ))
            })
    }

    /// What the calendar shows from `start` to `end`, less movies, episodes
    /// nobody monitors and episodes that already have a file.
    async fn upcoming_episodes(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> AppResult<Vec<CalendarEpisode>> {
        // Naming the libraries keeps the calendar from reading every movie.
        let libraries: Vec<String> = self
            .services
            .catalog
            .libraries
            .list(None)
            .await?
            .into_iter()
            .filter(|library| library.facet != MediaFacet::Movie)
            .map(|library| library.id)
            .collect();
        if libraries.is_empty() {
            return Ok(Vec::new());
        }
        let mut episodes = self
            .list_calendar_episodes(
                &User::system_execution_actor(),
                &start.to_string(),
                &end.to_string(),
                Some(libraries),
            )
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
            )
        };
        assert!(!due("2026-01-09T19:59:59Z", &yesterday), "08:59 is early");
        assert!(due("2026-01-09T20:00:00Z", &yesterday), "09:00");
        assert!(due("2026-01-10T10:30:00Z", &yesterday), "23:30, caught up");
        // Past local midnight the missed day is gone until the next 09:00.
        assert!(!due("2026-01-10T11:30:00Z", &yesterday), "00:30 is night");
    }

    #[test]
    fn a_day_gets_one_complete_run_and_a_failed_one_is_tried_again_hourly() {
        let send_at = at("2026-01-09T09:00:00Z");
        let due = |now: &str, status| {
            run_is_due(send_at, at(now), Some(&run(status, "2026-01-09T09:00:10Z")))
        };
        assert!(!due("2026-01-09T20:00:00Z", JobRunStatus::Completed));
        for status in [JobRunStatus::Warning, JobRunStatus::Failed] {
            assert!(!due("2026-01-09T09:30:00Z", status));
            assert!(due("2026-01-09T10:00:10Z", status));
        }
        assert!(run_is_due(send_at, send_at, None), "the very first run");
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
        // 02:30 does not exist on the spring day; the first real minute does.
        let in_the_gap = UpcomingEpisodeSettings {
            daily_time_local: "02:30".to_string(),
            ..berlin
        };
        assert_eq!(
            in_the_gap
                .send_at(at("2026-03-29T12:00:00Z"), 0)
                .expect("time"),
            at("2026-03-29T01:00:00Z")
        );
    }

    #[test]
    fn settings_are_checked_and_tidied() {
        let valid = UpcomingEpisodeSettings {
            daily_time_local: "7:05".to_string(),
            days_ahead: 14,
            time_zone: " Europe/Berlin ".to_string(),
        };
        let saved = valid.clone().validated().expect("valid");
        assert_eq!(saved.daily_time_local, "07:05");
        assert_eq!(saved.time_zone, "Europe/Berlin");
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
            assert!(refused.clone().validated().is_err(), "{refused:?}");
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
