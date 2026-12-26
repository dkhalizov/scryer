//! What the feed, the search and the walk over saved releases do with a
//! release they cannot, or must not, take now (P156).

use super::*;

/// Delay profiles whose reads fail while `broken` is set.
struct FlakyDelayProfiles {
    inner: Arc<dyn crate::ports::DelayProfileRepository>,
    broken: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl crate::ports::DelayProfileRepository for FlakyDelayProfiles {
    async fn list(&self) -> AppResult<Vec<crate::DelayProfile>> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(AppError::Repository(
                "synthetic delay profile read failure".into(),
            ));
        }
        self.inner.list().await
    }

    async fn save_many(&self, profiles: Vec<crate::DelayProfile>) -> AppResult<()> {
        self.inner.save_many(profiles).await
    }

    async fn delete(&self, id: &str) -> AppResult<bool> {
        self.inner.delete(id).await
    }
}

fn with_flaky_delay_profiles(
    app: AppUseCase,
    broken: bool,
) -> (AppUseCase, Arc<FlakyDelayProfiles>) {
    let profiles = Arc::new(FlakyDelayProfiles {
        inner: app.services.config.delay_profiles.clone(),
        broken: std::sync::atomic::AtomicBool::new(broken),
    });
    let app = app.with_test_overrides(|services| services.with_delay_profiles(profiles.clone()));
    (app, profiles)
}

/// The feed offers a release once. A cycle that fails between seeing it and
/// judging it hands it to the next one, whichever read failed.
#[tokio::test]
async fn an_rss_release_survives_every_read_that_fails_before_it_is_judged() {
    let release = streamed_rss_result(
        "indexer-a",
        "patient-guid",
        "Patient.Harbor.2024.1080p.WEB-DL-GRP",
    );
    // The page whose matching failed is still on top of the feed once more.
    let feed = Arc::new(SequencedFeedRssIndexerClient::new(vec![
        vec![release.clone()],
        vec![release],
    ]));
    let submissions = Arc::new(TrackingDownloadSubmissionRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user, _, repos) = bootstrap_with_acquisition_tracking_and_indexer_and_repos(
        Arc::new(StubDownloadClient::default()),
        submissions.clone(),
        Arc::new(TrackingPendingReleaseRepo::default()),
        wanted_items.clone(),
        feed.clone(),
    );
    let (app, profiles) = with_flaky_delay_profiles(app, false);
    seed_movie_wanted_for_acquisition(&app, &user, &wanted_items, "Patient Harbor", 2024).await;

    repos.titles.fail_get_by_id.store(true, Ordering::SeqCst);
    assert!(app.run_scheduled_rss_sync().await.is_err());
    assert_eq!(
        feed.feeds.lock().unwrap().len(),
        1,
        "fixture precondition: the read failed after the feed was polled"
    );

    repos.titles.fail_get_by_id.store(false, Ordering::SeqCst);
    profiles.broken.store(true, Ordering::SeqCst);
    assert!(app.run_scheduled_rss_sync().await.is_err());
    assert!(submissions.store.lock().await.is_empty());

    // From here on the feed is empty.
    profiles.broken.store(false, Ordering::SeqCst);
    repos.titles.fail_get_by_id.store(true, Ordering::SeqCst);
    let report = app.run_scheduled_rss_sync().await.expect("RSS cycle");
    assert_eq!(report.releases_grabbed, 0, "{report:?}");

    repos.titles.fail_get_by_id.store(false, Ordering::SeqCst);
    let report = app.run_scheduled_rss_sync().await.expect("RSS cycle");
    assert_eq!(report.releases_grabbed, 1, "{report:?}");
    assert!(
        app.runtime
            .acquisition
            .rss_unprocessed_titles
            .lock()
            .unwrap()
            .is_empty()
    );
}

/// Unreadable delay profiles are not "no delay": neither the search nor the
/// walk over saved releases grabs, and the saved release stays.
#[tokio::test]
async fn nothing_is_grabbed_while_the_delay_profiles_cannot_be_read() {
    for (saved, broken) in [(false, false), (false, true), (true, false), (true, true)] {
        let release_title = "Quiet.Delay.2024.1080p.WEB-DL-GRP";
        let submissions = Arc::new(TrackingDownloadSubmissionRepo::default());
        let pending_releases = Arc::new(TrackingPendingReleaseRepo::default());
        let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
        let (app, user) = bootstrap_with_acquisition_tracking_and_indexer(
            Arc::new(StubDownloadClient::default()),
            submissions.clone(),
            pending_releases.clone(),
            wanted_items.clone(),
            Arc::new(FixedReleaseIndexerClient::new(release_title)),
        );
        let (app, _) = with_flaky_delay_profiles(app, broken);
        let (title, wanted_id) =
            seed_movie_wanted_for_acquisition(&app, &user, &wanted_items, "Quiet Delay", 2024)
                .await;
        let row = pending_movie_release(
            &wanted_id,
            &title,
            release_title,
            PendingReleaseStatus::Standby,
        );
        if saved {
            pending_releases
                .insert_pending_release(&row)
                .await
                .expect("save the release");
        }

        app.run_background_acquisition_cycle_once().await;

        assert_eq!(
            submissions.store.lock().await.len(),
            usize::from(!broken),
            "saved: {saved}, broken: {broken}"
        );
        if saved && broken {
            assert_eq!(
                pending_status(&app, &row.id).await,
                PendingReleaseStatus::Standby
            );
        }
    }
}
