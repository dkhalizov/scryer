//! What the background acquisition poller does when it cannot read its
//! settings.

use super::*;
use crate::settings::runtime::{ACQUISITION_ENABLED_KEY, ACQUISITION_WALK_INTERVAL_SECONDS_KEY};

/// Starts the poller over `settings` and waits until its loop runs.
async fn start_poller(
    settings: &Arc<StoredSettingsRepo>,
) -> (AppUseCase, tokio_util::sync::DropGuard) {
    let (app, _) = bootstrap_with_settings_repo_and_profiles(
        settings.clone(),
        Arc::new(StoredQualityProfileRepo::default()),
        Arc::new(MockIndexerClient),
    );
    let token = tokio_util::sync::CancellationToken::new();
    tokio::spawn(crate::start_background_acquisition_poller(
        app.clone(),
        token.clone(),
    ));
    settle().await;
    assert!(
        app.runtime
            .jobs
            .job_run_tracker
            .all_next_runs()
            .await
            .contains_key(&JobKey::ListSync),
        "the poller scheduled its jobs"
    );
    (app, token.drop_guard())
}

/// The clock is paused: it only moves on once every task waits.
async fn settle() {
    sleep(Duration::from_secs(1)).await;
}

async fn acquisition_is_scheduled(app: &AppUseCase) -> bool {
    app.runtime
        .jobs
        .job_run_tracker
        .all_next_runs()
        .await
        .contains_key(&JobKey::PendingReleaseProcessing)
}

async fn set_settings_readable(settings: &StoredSettingsRepo, readable: bool) {
    *settings.read_error_key.lock().await =
        (!readable).then(|| ACQUISITION_WALK_INTERVAL_SECONDS_KEY.to_string());
}

#[tokio::test(start_paused = true)]
async fn acquisition_stays_off_until_its_settings_can_be_read() {
    let settings = Arc::new(StoredSettingsRepo::default());
    set_settings_readable(&settings, false).await;

    let (app, _poller) = start_poller(&settings).await;
    assert!(
        !acquisition_is_scheduled(&app).await,
        "the stored settings may have acquisition off"
    );

    set_settings_readable(&settings, true).await;
    wait_until("the poller to read its settings again", || {
        acquisition_is_scheduled(&app)
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_switch_off_the_poller_could_not_read_is_applied_later() {
    let settings = Arc::new(StoredSettingsRepo::default());
    let (app, _poller) = start_poller(&settings).await;
    assert!(acquisition_is_scheduled(&app).await);

    set_settings_readable(&settings, false).await;
    settings
        .set_value(SETTINGS_SCOPE_SYSTEM, ACQUISITION_ENABLED_KEY, "false")
        .await;
    app.runtime
        .events
        .settings_changed_broadcast
        .send(vec![ACQUISITION_ENABLED_KEY.to_string()])
        .expect("the poller listens for settings changes");
    settle().await;
    assert!(acquisition_is_scheduled(&app).await);

    set_settings_readable(&settings, true).await;
    wait_until("the poller to switch acquisition off", || async {
        !acquisition_is_scheduled(&app).await
    })
    .await;
}
