//! fork (P166): the daily upcoming-episode alerts against the real stores.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use scryer_application::testing::AppUseCaseTestExt;
use scryer_application::{
    AppError, AppResult, AppUseCase, EpisodeUpdate, InsertMediaFileInput, JobKey, JobRunStatus,
    MediaFileRepository as _, NotificationClient, NotificationPayload, NotificationPluginProvider,
    ShowRepository as _, UPCOMING_EPISODE_SETTINGS_KEY, UpcomingEpisodeSettings,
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
    failing: Arc<Mutex<HashSet<String>>>,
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
        if self.chat.failing.lock().unwrap().contains(&self.channel) {
            return Err(AppError::Repository("injected send failure".into()));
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

async fn subscribe(app: &AppUseCase, user: &User, channel: &str, title_id: Option<&str>) {
    let channel = app
        .create_notification_channel(user, channel.into(), CHANNEL_TYPE.into(), "{}".into(), true)
        .await
        .expect("channel");
    app.create_notification_subscription(
        user,
        channel.id,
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

async fn series(app: &AppUseCase, user: &User, name: &str) -> Title {
    app.add_title(
        user,
        NewTitle {
            name: name.to_string(),
            facet: MediaFacet::Series,
            monitored: true,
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
        overview: Some(format!("What happens in part {number}.")),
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

    let two = season(&ctx, &title, "2").await;
    let specials = season(&ctx, &title, "0").await;
    // Created out of order: the message lists them by number.
    let tenth = episode(&ctx, &two, 10, "2026-03-10", true).await;
    episode(&ctx, &two, 9, "2026-03-10", true).await;
    // None of these may be announced.
    let on_disk = episode(&ctx, &two, 8, "2026-03-10", true).await;
    episode(&ctx, &two, 11, "2026-03-10", false).await;
    episode(&ctx, &two, 12, "2026-03-12", true).await;
    episode(&ctx, &specials, 1, "2026-03-10", false).await;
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

    subscribe(&app, &user, "first", None).await;
    subscribe(&app, &user, "second", None).await;
    subscribe(&app, &user, "other series only", Some(&other.id)).await;

    chat.failing.lock().unwrap().insert("second".to_string());
    let now = at("2026-03-09T09:00:00Z");
    let report = app.announce_upcoming_episodes(now).await.expect("run");
    assert_eq!((report.messages_sent, report.messages_failed), (1, 1));
    assert_eq!(
        chat.take(),
        vec![(
            "first".to_string(),
            "2 new episodes: Harbour Lights".to_string(),
            "Airs tomorrow: Tuesday, 10 March 2026\n\n\
             Season 2, Episode 9: Part 9\nWhat happens in part 9.\n\n\
             Season 2, Episode 10: Part 10\nWhat happens in part 10."
                .to_string(),
        )]
    );

    // After a restart only the channel that failed is served.
    chat.failing.lock().unwrap().clear();
    let app = start_app(&ctx, &chat);
    let report = app.announce_upcoming_episodes(now).await.expect("retry");
    assert_eq!((report.messages_sent, report.messages_failed), (1, 0));
    assert_eq!(chat.channels(), vec!["second"]);

    // A moved date is not a new episode.
    ctx.shows
        .update_episode(
            &tenth.id,
            EpisodeUpdate {
                air_date: Some(Some("2026-03-11".to_string())),
                ..Default::default()
            },
        )
        .await
        .expect("move the air date");
    let report = app.announce_upcoming_episodes(now).await.expect("again");
    assert_eq!((report.messages_sent, report.messages_failed), (0, 0));
    assert!(chat.take().is_empty());

    // The next day the window reaches episode 12, and only that is new.
    app.announce_upcoming_episodes(at("2026-03-10T09:00:00Z"))
        .await
        .expect("next day");
    let sent = chat.take();
    assert_eq!(sent.len(), 2);
    for (_, title, message) in sent {
        assert_eq!(title, "New episode: Harbour Lights");
        assert!(message.starts_with("Airs in 2 days: Thursday, 12 March 2026"));
    }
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
    let save = async |daily_time_local: &str| {
        app.update_upcoming_episode_settings(
            &user,
            UpcomingEpisodeSettings {
                daily_time_local: daily_time_local.to_string(),
                ..Default::default()
            },
        )
        .await
        .expect("save settings");
    };
    let runs = async || {
        app.list_job_runs(&user, JobKey::UpcomingEpisodeAlerts, 10)
            .await
            .expect("job runs")
    };

    save("00:00").await;
    app.announce_upcoming_episodes(now).await.expect("run");
    app.tick_upcoming_episode_alerts(now).await.expect("tick");
    assert!(chat.take().is_empty());
    assert!(runs().await.is_empty());

    // Too early, then due, then done for the day.
    subscribe(&app, &user, "late subscriber", None).await;
    save("23:59").await;
    let early = now.date_naive().and_hms_opt(23, 58, 0).unwrap().and_utc();
    app.tick_upcoming_episode_alerts(early).await.expect("tick");
    assert!(chat.take().is_empty());
    assert!(runs().await.is_empty());

    save("00:00").await;
    for _ in 0..2 {
        app.tick_upcoming_episode_alerts(now).await.expect("tick");
    }
    // Being sent now also shows that the runs without a subscriber kept nothing.
    assert_eq!(chat.channels(), vec!["late subscriber"]);
    let runs = runs().await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, JobRunStatus::Completed);
}
