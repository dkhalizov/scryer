//! fork (P166): the daily upcoming-episode alerts against the real stores.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use scryer_application::testing::AppUseCaseTestExt;
use scryer_application::{
    AppError, AppResult, AppUseCase, EpisodeUpdate, InsertMediaFileInput, JobKey, JobRunStatus,
    MediaFileRepository as _, NotificationClient, NotificationPayload, NotificationPluginProvider,
    PluginFailureReason, ShowRepository as _, UPCOMING_EPISODE_SETTINGS_KEY, UpcomingEpisodeReport,
    UpcomingEpisodeSettings,
};
use scryer_domain::{
    Collection, ConfigFieldDef, Episode, Id, MediaFacet, NewTitle, NotificationChannelConfig,
    Title, User,
};
use scryer_infrastructure_notifications::notifications::store::NotificationStore;
use scryer_infrastructure_sql::types::SettingDefinitionSeed;

use crate::common::TestContext;

const CHANNEL_TYPE: &str = "fixturechat";

/// Sends nothing; remembers `(channel, title, message)` and fails on request.
#[derive(Clone, Default)]
struct FixtureChat {
    sent: Arc<Mutex<Vec<(String, String, String)>>>,
    failing: Arc<Mutex<HashMap<String, AppError>>>,
}

impl FixtureChat {
    fn take(&self) -> Vec<(String, String, String)> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }

    fn channels(&self) -> Vec<String> {
        self.take().into_iter().map(|(name, ..)| name).collect()
    }
}

struct FixtureChatClient {
    chat: FixtureChat,
    channel: String,
}

#[async_trait]
impl NotificationClient for FixtureChatClient {
    async fn send_notification(&self, payload: &NotificationPayload) -> AppResult<()> {
        assert_eq!(payload.event_type.as_str(), "upcoming_episode");
        if let Some(error) = self.chat.failing.lock().unwrap().get(&self.channel) {
            return Err(error.clone());
        }
        self.chat.sent.lock().unwrap().push((
            self.channel.clone(),
            payload.summary_title.clone(),
            payload.summary_message.clone(),
        ));
        Ok(())
    }
}

impl NotificationPluginProvider for FixtureChat {
    fn client_for_channel(
        &self,
        config: &NotificationChannelConfig,
    ) -> Option<Arc<dyn NotificationClient>> {
        Some(Arc::new(FixtureChatClient {
            chat: self.clone(),
            channel: config.name.clone(),
        }))
    }

    fn available_provider_types(&self) -> Vec<String> {
        vec![CHANNEL_TYPE.to_string()]
    }

    fn config_fields_for_provider(&self, _: &str) -> Vec<ConfigFieldDef> {
        Vec::new()
    }

    fn plugin_name_for_provider(&self, _: &str) -> Option<String> {
        Some("Fixture Chat".to_string())
    }
}

/// A fresh application over the same database, as after a restart.
fn start_app(ctx: &TestContext, chat: &FixtureChat) -> AppUseCase {
    ctx.app.with_test_overrides(|builder| {
        builder
            .with_notification_store(Arc::new(NotificationStore::new(
                ctx.db.datastore(),
                ctx.db.encryption_key_state(),
            )))
            .with_notification_provider(Arc::new(chat.clone()))
    })
}

async fn channel(app: &AppUseCase, user: &User, name: &str) -> String {
    app.create_notification_channel(user, name.into(), CHANNEL_TYPE.into(), "{}".into(), true)
        .await
        .expect("channel")
        .id
}

async fn subscribe(app: &AppUseCase, user: &User, channel_id: &str, title_id: Option<&str>) {
    app.create_notification_subscription(
        user,
        channel_id.to_string(),
        "upcoming_episode".into(),
        if title_id.is_some() {
            "title"
        } else {
            "global"
        }
        .into(),
        title_id.map(str::to_string),
        true,
    )
    .await
    .expect("subscription");
}

async fn save_settings(
    ctx: &TestContext,
    app: &AppUseCase,
    user: &User,
    daily_time_local: &str,
    days_ahead: i32,
    time_zone: &str,
) {
    ctx.settings_store
        .batch_ensure_setting_definitions(vec![SettingDefinitionSeed {
            category: "service".into(),
            scope: "system".into(),
            key_name: UPCOMING_EPISODE_SETTINGS_KEY.into(),
            data_type: "json".into(),
            default_value_json: "null".into(),
            is_sensitive: false,
            validation_json: None,
        }])
        .await
        .expect("setting definition");
    app.update_upcoming_episode_settings(
        user,
        UpcomingEpisodeSettings {
            daily_time_local: daily_time_local.to_string(),
            days_ahead,
            time_zone: time_zone.to_string(),
        },
    )
    .await
    .expect("save settings");
}

async fn series(app: &AppUseCase, user: &User, name: &str) -> Title {
    app.add_title(
        user,
        NewTitle {
            name: name.to_string(),
            facet: MediaFacet::Series,
            monitored: true,
            overview: Some("What the series is about.".to_string()),
            ..Default::default()
        },
    )
    .await
    .expect("series")
}

async fn season(ctx: &TestContext, title: &Title, number: &str) -> Collection {
    let season = Collection {
        id: Id::new().0,
        title_id: title.id.clone(),
        collection_type: scryer_domain::CollectionType::Season,
        collection_index: number.to_string(),
        label: None,
        ordered_path: None,
        narrative_order: None,
        first_episode_number: None,
        last_episode_number: None,
        monitored: true,
        created_at: Utc::now(),
    };
    ctx.shows
        .create_collection(season.clone())
        .await
        .expect("season");
    season
}

async fn episode(
    ctx: &TestContext,
    season: &Collection,
    number: u32,
    air_date: &str,
    monitored: bool,
) -> Episode {
    let episode = Episode {
        id: Id::new().0,
        title_id: season.title_id.clone(),
        collection_id: Some(season.id.clone()),
        episode_type: scryer_domain::EpisodeType::Standard,
        episode_number: Some(number.to_string()),
        season_number: Some(season.collection_index.clone()),
        episode_label: None,
        title: Some(format!("Part {number}")),
        air_date: Some(air_date.to_string()),
        duration_seconds: None,
        has_multi_audio: false,
        has_subtitle: false,
        is_filler: false,
        is_recap: false,
        absolute_number: None,
        contiguous_absolute_number: None,
        // A special here has none, and the calendar then shows the series one.
        overview: (season.collection_index != "0")
            .then(|| format!("What happens in part {number}.")),
        tvdb_id: None,
        tmdb_id: None,
        image_url: None,
        monitored,
        created_at: Utc::now(),
    };
    ctx.shows
        .create_episode(episode.clone())
        .await
        .expect("episode");
    episode
}

fn at(value: &str) -> DateTime<Utc> {
    value.parse().expect("instant")
}

#[tokio::test]
async fn each_episode_reaches_each_channel_once_across_failures_restarts_and_moved_dates() {
    let ctx = TestContext::new().await;
    let chat = FixtureChat::default();
    let app = start_app(&ctx, &chat);
    let user = app.find_or_create_default_user().await.expect("user");
    let title = series(&app, &user, "Harbour Lights").await;
    let other = series(&app, &user, "Quiet Orchard").await;

    // 09:00 on 10 March in Auckland is still the evening of 9 March in UTC.
    save_settings(&ctx, &app, &user, "09:00", 3, "Pacific/Auckland").await;
    let now = at("2026-03-09T20:00:00Z");

    let two = season(&ctx, &title, "2").await;
    let specials = season(&ctx, &title, "0").await;
    // Created out of order: the message lists them by number.
    let tenth = episode(&ctx, &two, 10, "2026-03-13", true).await;
    episode(&ctx, &two, 9, "2026-03-13", true).await;
    episode(&ctx, &specials, 1, "2026-03-13", true).await;
    // None of these may be announced.
    let on_disk = episode(&ctx, &two, 8, "2026-03-13", true).await;
    episode(&ctx, &two, 11, "2026-03-13", false).await;
    episode(&ctx, &two, 12, "2026-03-14", true).await;
    episode(&ctx, &two, 7, "2026-03-09", true).await;
    episode(&ctx, &specials, 2, "2026-03-13", false).await;
    let file = ctx
        .media_files
        .insert_media_file(&InsertMediaFileInput {
            title_id: title.id.clone(),
            file_path: "/library/Harbour Lights/S02E08.mkv".to_string(),
            size_bytes: 1,
            ..Default::default()
        })
        .await
        .expect("file");
    ctx.media_files
        .link_file_to_episode(&file, &on_disk.id)
        .await
        .expect("link");

    // Two subscriptions of one channel match the same episodes.
    let first = channel(&app, &user, "first").await;
    subscribe(&app, &user, &first, None).await;
    subscribe(&app, &user, &first, Some(&title.id)).await;
    let second = channel(&app, &user, "second").await;
    subscribe(&app, &user, &second, None).await;
    let elsewhere = channel(&app, &user, "other series only").await;
    subscribe(&app, &user, &elsewhere, Some(&other.id)).await;
    let switched_off = channel(&app, &user, "switched off").await;
    subscribe(&app, &user, &switched_off, None).await;
    app.update_notification_channel(&user, switched_off, None, None, Some(false))
        .await
        .expect("switch off");

    chat.failing.lock().unwrap().insert(
        "second".to_string(),
        AppError::Repository("injected send failure".into()),
    );
    let report = app.announce_upcoming_episodes(now).await.expect("run");
    assert_eq!(
        report,
        UpcomingEpisodeReport {
            messages_sent: 2,
            // Two messages were owed; the second was not tried.
            failures: vec!["second: repository: injected send failure".to_string()],
            try_again: true,
        }
    );
    assert_eq!(
        chat.take(),
        vec![
            (
                "first".to_string(),
                "Harbour Lights: new episode in 3 days".to_string(),
                "Friday, 13 March\nSpecial 1: Part 1".to_string(),
            ),
            (
                "first".to_string(),
                "Harbour Lights: 2 new episodes in 3 days".to_string(),
                "Friday, 13 March\n\
                 Season 2, Episode 9: Part 9\n\
                 Season 2, Episode 10: Part 10"
                    .to_string(),
            ),
        ]
    );

    // After a restart only the channel that failed is served, and two runs at
    // once do not serve it twice.
    chat.failing.lock().unwrap().clear();
    let app = start_app(&ctx, &chat);
    let (one, two) = tokio::join!(
        app.announce_upcoming_episodes(now),
        app.announce_upcoming_episodes(now)
    );
    assert_eq!(
        one.expect("retry").messages_sent + two.expect("retry").messages_sent,
        2
    );
    assert_eq!(chat.channels(), vec!["second", "second"]);

    // A moved date is not a new episode.
    ctx.shows
        .update_episode(
            &tenth.id,
            EpisodeUpdate {
                air_date: Some(Some("2026-03-12".to_string())),
                ..Default::default()
            },
        )
        .await
        .expect("move the air date");
    let report = app.announce_upcoming_episodes(now).await.expect("again");
    assert_eq!(report, UpcomingEpisodeReport::default());
    assert!(chat.take().is_empty());

    // The next day the window reaches episode 12, and only that is new.
    app.announce_upcoming_episodes(at("2026-03-10T20:00:00Z"))
        .await
        .expect("next day");
    let sent = chat.take();
    assert_eq!(sent.len(), 2);
    for (_, title, message) in sent {
        assert_eq!(title, "Harbour Lights: new episode in 3 days");
        assert_eq!(
            message,
            "Saturday, 14 March\nSeason 2, Episode 12: Part 12\nWhat happens in part 12."
        );
    }
}

#[tokio::test]
async fn a_failed_receipt_write_does_not_stop_the_next_channel() {
    let ctx = TestContext::new().await;
    let chat = FixtureChat::default();
    let app = start_app(&ctx, &chat);
    let user = app.find_or_create_default_user().await.expect("user");
    let title = series(&app, &user, "Harbour Lights").await;
    let one = season(&ctx, &title, "1").await;
    episode(&ctx, &one, 1, "2026-03-10", true).await;
    for name in ["one", "two"] {
        let id = channel(&app, &user, name).await;
        subscribe(&app, &user, &id, None).await;
    }
    sqlx::query(
        "CREATE TRIGGER refuse_receipts BEFORE INSERT ON import_space_notification_receipts \
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END",
    )
    .execute(&ctx.db.pool)
    .await
    .expect("trigger");

    let report = app
        .announce_upcoming_episodes(at("2026-03-09T09:00:00Z"))
        .await
        .expect("run");
    assert_eq!(report.messages_sent, 2);
    assert_eq!(report.failures.len(), 2, "{:?}", report.failures);
    // An hourly retry would repeat messages that arrived.
    assert!(!report.try_again);
    let mut channels = chat.channels();
    channels.sort();
    assert_eq!(channels, vec!["one", "two"]);
}

#[tokio::test]
async fn nobody_subscribed_means_nothing_sent_and_nothing_remembered() {
    let ctx = TestContext::new().await;
    let chat = FixtureChat::default();
    let app = start_app(&ctx, &chat);
    let user = app.find_or_create_default_user().await.expect("user");
    let title = series(&app, &user, "Harbour Lights").await;
    let one = season(&ctx, &title, "1").await;
    let now = Utc::now();
    // Tomorrow, so a test that runs over midnight still has it in the window.
    let tomorrow = now.date_naive().succ_opt().unwrap();
    episode(&ctx, &one, 1, &tomorrow.to_string(), true).await;
    let runs = async || {
        app.list_job_runs(&user, JobKey::UpcomingEpisodeAlerts, 10)
            .await
            .expect("job runs")
    };

    save_settings(&ctx, &app, &user, "00:00", 2, "UTC").await;
    app.announce_upcoming_episodes(now).await.expect("run");
    app.tick_upcoming_episode_alerts(now).await.expect("tick");
    assert!(chat.take().is_empty());
    assert!(runs().await.is_empty());

    // Too early, then due, then done for the day.
    let late = channel(&app, &user, "late subscriber").await;
    subscribe(&app, &user, &late, None).await;
    save_settings(&ctx, &app, &user, "23:59", 2, "UTC").await;
    let early = now.date_naive().and_hms_opt(23, 58, 0).unwrap().and_utc();
    app.tick_upcoming_episode_alerts(early).await.expect("tick");
    assert!(chat.take().is_empty());
    assert!(runs().await.is_empty());

    save_settings(&ctx, &app, &user, "00:00", 2, "UTC").await;
    for _ in 0..2 {
        app.tick_upcoming_episode_alerts(now).await.expect("tick");
    }
    // Being sent now also shows that the runs without a subscriber kept nothing.
    assert_eq!(chat.channels(), vec!["late subscriber"]);
    let done = runs().await;
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].status, JobRunStatus::Completed);

    // Somebody who subscribes after the day's run is served at once. A blocked
    // bot (403) ends the day complete, with the reason in the summary; a send
    // that may work later ends it as a warning, which is run again in an hour.
    for (name, error, status) in [
        (
            "blocked",
            AppError::native_client_failed(
                PluginFailureReason::for_http_status(reqwest::StatusCode::FORBIDDEN),
                "bot was blocked by the user",
            ),
            JobRunStatus::Completed,
        ),
        (
            "unreachable",
            AppError::Repository("no answer".into()),
            JobRunStatus::Warning,
        ),
    ] {
        let summary = format!("{name}: {error}");
        chat.failing.lock().unwrap().insert(name.to_string(), error);
        let id = channel(&app, &user, name).await;
        subscribe(&app, &user, &id, None).await;
        app.tick_upcoming_episode_alerts(now).await.expect("tick");
        let last = runs().await.remove(0);
        assert_eq!(last.status, status, "{name}");
        let text = last.summary_text.expect("summary");
        assert!(text.contains(&summary), "{text}");
    }
    assert_eq!(runs().await.len(), 3);
}
