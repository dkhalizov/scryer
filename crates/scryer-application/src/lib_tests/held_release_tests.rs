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

/// A read that fails while a saved release is judged says nothing about it:
/// the walk keeps the row, does not go on to a lesser one, and the next walk
/// grabs it.
#[tokio::test]
async fn a_saved_release_that_could_not_be_judged_is_kept() {
    let pending_releases = Arc::new(TrackingPendingReleaseRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user, _, repos) = bootstrap_with_acquisition_tracking_and_indexer_and_repos(
        Arc::new(StubDownloadClient::default()),
        Arc::new(TrackingDownloadSubmissionRepo::default()),
        pending_releases.clone(),
        wanted_items.clone(),
        Arc::new(MockIndexerClient),
    );
    let (title, wanted_id) =
        seed_movie_wanted_for_acquisition(&app, &user, &wanted_items, "Kept Harbor", 2024).await;
    let row = |release_title: &str, release_score| PendingRelease {
        release_score,
        ..pending_movie_release(
            &wanted_id,
            &title,
            release_title,
            PendingReleaseStatus::Standby,
        )
    };
    let better = row("Kept.Harbor.2024.1080p.WEB-DL-GRP", 200);
    let lesser = row("Kept.Harbor.2024.720p.WEB-DL-GRP", 100);
    for release in [&better, &lesser] {
        pending_releases
            .insert_pending_release(release)
            .await
            .expect("save the release");
    }

    repos.titles.fail_get_by_id.store(true, Ordering::SeqCst);
    let outcome = walk_saved_releases(&app, &wanted_id).await;
    assert!(
        matches!(
            outcome,
            crate::acquisition_workflow::StandbyRecoveryOutcome::Deferred { .. }
        ),
        "{outcome:?}"
    );
    for release in [&better, &lesser] {
        assert_eq!(
            pending_status(&app, &release.id).await,
            PendingReleaseStatus::Standby
        );
    }

    repos.titles.fail_get_by_id.store(false, Ordering::SeqCst);
    walk_saved_releases(&app, &wanted_id).await;
    assert_eq!(
        pending_status(&app, &better.id).await,
        PendingReleaseStatus::Grabbed
    );
}

async fn walk_saved_releases(
    app: &AppUseCase,
    wanted_id: &str,
) -> crate::acquisition_workflow::StandbyRecoveryOutcome {
    let wanted = app
        .services
        .workflow
        .acquisition_scope_states
        .get_acquisition_scope_state_by_id(wanted_id)
        .await
        .expect("load the scope")
        .expect("the scope exists");
    let snapshot = crate::acquisition_workflow::DownloadClientSnapshot::fetch(app).await;
    crate::acquisition_workflow::try_saved_candidates(
        app,
        &wanted,
        None,
        None,
        &snapshot,
        &Utc::now(),
        &crate::domain_events::DomainEventActor::system(),
    )
    .await
}

struct FailingGrabLedger;

#[async_trait::async_trait]
impl crate::ports::AcquisitionStateRepository for FailingGrabLedger {
    async fn commit_successful_grab(&self, _commit: &SuccessfulGrabCommit) -> AppResult<()> {
        Err(AppError::Repository("synthetic grab write failure".into()))
    }
}

/// The client took the release, so it is grabbed even when Scryer cannot write
/// that down: a row given back would be grabbed a second time.
#[tokio::test]
async fn a_grab_the_client_took_is_not_given_back_when_its_record_fails() {
    let submissions = Arc::new(TrackingDownloadSubmissionRepo::default());
    let pending_releases = Arc::new(TrackingPendingReleaseRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user) = bootstrap_with_acquisition_tracking(
        Arc::new(StubDownloadClient::default()),
        submissions.clone(),
        pending_releases.clone(),
        wanted_items.clone(),
    );
    let app = app.with_test_overrides(|services| {
        services.with_acquisition_state(Arc::new(FailingGrabLedger))
    });
    let (title, wanted_id) =
        seed_movie_wanted_for_acquisition(&app, &user, &wanted_items, "Taken Harbor", 2024).await;
    let saved = pending_movie_release(
        &wanted_id,
        &title,
        "Taken.Harbor.2024.1080p.WEB-DL-GRP",
        PendingReleaseStatus::Standby,
    );
    pending_releases
        .insert_pending_release(&saved)
        .await
        .expect("save the release");

    walk_saved_releases(&app, &wanted_id).await;

    assert_eq!(submissions.store.lock().await.len(), 1);
    assert_eq!(
        pending_status(&app, &saved.id).await,
        PendingReleaseStatus::Grabbed
    );
}

struct PackFeedFixture {
    app: AppUseCase,
    title: Title,
    episode_ids: Vec<String>,
    submissions: Arc<TrackingDownloadSubmissionRepo>,
    wanted_items: Arc<TrackingAcquisitionScopeStateRepo>,
}

/// "Tidal Archive", one season of two missing, monitored episodes, and a feed
/// with one item per release name.
async fn pack_feed_fixture(release_titles: &[&str]) -> PackFeedFixture {
    let submissions = Arc::new(TrackingDownloadSubmissionRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let results = release_titles
        .iter()
        .enumerate()
        .map(|(index, release)| {
            streamed_rss_result("indexer-a", &format!("pack-guid-{index}"), release)
        })
        .collect();
    let (app, user) = bootstrap_with_acquisition_tracking_and_indexer(
        Arc::new(StubDownloadClient::default()),
        submissions.clone(),
        Arc::new(TrackingPendingReleaseRepo::default()),
        wanted_items.clone(),
        Arc::new(FixedFeedRssIndexerClient { results }),
    );
    let title = app
        .add_title(
            &user,
            NewTitle {
                name: "Tidal Archive".into(),
                sort_title: Some("Tidal Archive".into()),
                slug: Some("tidal-archive".into()),
                facet: MediaFacet::Series,
                monitored: true,
                content_status: Some("Continuing".into()),
                ..Default::default()
            },
        )
        .await
        .expect("create monitored series");
    wanted_items
        .remember_title_facet(&title.id, MediaFacet::Series)
        .await;
    let season = app
        .create_collection(
            &user,
            title.id.clone(),
            "season".into(),
            "1".into(),
            Some("Season 1".into()),
            None,
            Some("1".into()),
            Some("2".into()),
        )
        .await
        .expect("create season");
    let mut episode_ids = Vec::new();
    for number in 1..=2 {
        let episode = app
            .create_episode(
                &user,
                title.id.clone(),
                Some(season.id.clone()),
                "standard".into(),
                Some("1".into()),
                Some(number.to_string()),
                Some(format!("S01E{number:02}")),
                Some(format!("S01E{number:02}")),
                Some("2024-01-01".into()),
                Some(1_440),
                false,
                false,
            )
            .await
            .expect("create episode");
        episode_ids.push(episode.id);
    }
    PackFeedFixture {
        app,
        title,
        episode_ids,
        submissions,
        wanted_items,
    }
}

/// All releases of one pack in the feed compete, and one of them is grabbed.
/// The order the feed lists them in decides nothing.
#[tokio::test]
async fn rss_grabs_the_best_release_of_a_pack_and_only_that_one() {
    let best = "Tidal.Archive.S01.COMPLETE.1080p.WEB-DL-GRP";
    let fixture = pack_feed_fixture(&["Tidal.Archive.S01.COMPLETE.720p.WEB-DL-GRP", best]).await;

    let report = fixture
        .app
        .run_scheduled_rss_sync()
        .await
        .expect("RSS sync");

    assert_eq!(report.releases_grabbed, 1, "{report:?}");
    let grabbed = fixture
        .submissions
        .store
        .lock()
        .await
        .iter()
        .map(|submission| submission.source_title.clone())
        .collect::<Vec<_>>();
    assert_eq!(grabbed, [Some(best.to_string())]);
}

/// A pack that covers a paused episode is not grabbed, whichever of its
/// episodes is paused.
#[tokio::test]
async fn rss_does_not_grab_a_pack_over_a_paused_episode() {
    let fixture = pack_feed_fixture(&["Tidal.Archive.S01.COMPLETE.1080p.WEB-DL-GRP"]).await;
    fixture
        .wanted_items
        .upsert_acquisition_scope_state(&rfc119_wanted_state(
            &fixture.title,
            "episode",
            fixture.episode_ids.last().cloned(),
            AcquisitionScopeStatus::Paused,
        ))
        .await
        .expect("pause the last episode");

    let report = fixture
        .app
        .run_scheduled_rss_sync()
        .await
        .expect("RSS sync");

    assert_eq!(report.releases_matched, 1, "{report:?}");
    assert_eq!(report.releases_grabbed, 0, "{report:?}");
    assert!(fixture.submissions.store.lock().await.is_empty());
}

/// The walk over saved releases keeps such a pack too, and takes it once the
/// episode is resumed.
#[tokio::test]
async fn a_saved_pack_over_a_paused_episode_waits_until_it_is_resumed() {
    let fixture = pack_feed_fixture(&[]).await;
    let state = |episode_id: &String, status| {
        rfc119_wanted_state(&fixture.title, "episode", Some(episode_id.clone()), status)
    };
    let anchor = state(&fixture.episode_ids[0], AcquisitionScopeStatus::Wanted);
    let mut other = state(&fixture.episode_ids[1], AcquisitionScopeStatus::Paused);
    for row in [&anchor, &other] {
        fixture
            .wanted_items
            .upsert_acquisition_scope_state(row)
            .await
            .expect("store the episode state");
    }
    let saved = crate::types::PendingRelease {
        // The helper's size is far too small for a season.
        release_size_bytes: None,
        ..pending_movie_release(
            &anchor.id,
            &fixture.title,
            "Tidal.Archive.S01.COMPLETE.1080p.WEB-DL-GRP",
            PendingReleaseStatus::Standby,
        )
    };
    fixture
        .app
        .services
        .workflow
        .pending_releases
        .insert_pending_release(&saved)
        .await
        .expect("save the pack");

    walk_saved_releases(&fixture.app, &anchor.id).await;
    assert!(fixture.submissions.store.lock().await.is_empty());
    assert_eq!(
        pending_status(&fixture.app, &saved.id).await,
        PendingReleaseStatus::Standby
    );

    other.status = AcquisitionScopeStatus::Wanted;
    fixture
        .wanted_items
        .upsert_acquisition_scope_state(&other)
        .await
        .expect("resume the episode");
    walk_saved_releases(&fixture.app, &anchor.id).await;
    assert_eq!(fixture.submissions.store.lock().await.len(), 1);
}

/// A cycle out of budget carries the waiting rows it did not reach. A row
/// dismissed meanwhile is not grabbed from that copy.
#[tokio::test]
async fn a_dismissed_release_is_not_grabbed_from_the_carry_over() {
    let pending_releases = Arc::new(TrackingPendingReleaseRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user) = bootstrap_with_acquisition_tracking_and_indexer(
        Arc::new(StubDownloadClient::default()),
        Arc::new(TrackingDownloadSubmissionRepo::default()),
        pending_releases.clone(),
        wanted_items.clone(),
        Arc::new(MockIndexerClient),
    );
    let mut row_ids = Vec::new();
    for name in ["Dismissed Harbor", "Dismissed Meadow"] {
        let (title, wanted_id) =
            seed_movie_wanted_for_acquisition(&app, &user, &wanted_items, name, 2024).await;
        let row = pending_movie_release(
            &wanted_id,
            &title,
            &format!("{}.2024.1080p.WEB-DL-GRP", name.replace(' ', ".")),
            PendingReleaseStatus::Waiting,
        );
        pending_releases
            .insert_pending_release(&row)
            .await
            .expect("park the release");
        row_ids.push(row.id);
    }

    // A spent budget still processes one title.
    let first = app
        .run_scheduled_rss_sync_within(std::time::Duration::ZERO)
        .await
        .expect("first RSS cycle");
    assert_eq!(first.releases_grabbed, 1, "{first:?}");
    let mut left = Vec::new();
    for id in &row_ids {
        if pending_status(&app, id).await == PendingReleaseStatus::Waiting {
            left.push(id);
        }
    }
    assert_eq!(left.len(), 1, "one title is carried over");
    pending_releases
        .update_pending_release_status(left[0], PendingReleaseStatus::Dismissed, None)
        .await
        .expect("dismiss the release");

    let second = app
        .run_scheduled_rss_sync()
        .await
        .expect("second RSS cycle");

    assert_eq!(second.releases_grabbed, 0, "{second:?}");
    assert_eq!(
        pending_status(&app, left[0]).await,
        PendingReleaseStatus::Dismissed
    );
}

/// fork (P116): two waiting releases of one quality from two indexers. While
/// the indexer of the better one rests, the feed takes the other one and the
/// better one goes on waiting.
#[tokio::test]
async fn rss_keeps_a_waiting_release_while_its_indexer_rests() {
    let preferred = rss_grab_from_two_indexers(None).await.0;

    let (grabbed, rows) = rss_grab_from_two_indexers(Some(&preferred)).await;

    assert_ne!(grabbed, preferred);
    let kept = rows
        .iter()
        .find(|row| row.indexer_id.as_deref() == Some(preferred.as_str()))
        .expect("the row exists");
    assert_eq!(kept.status, PendingReleaseStatus::Waiting);
    assert_eq!(
        kept.last_decision_code.as_deref(),
        Some("indexer_backed_off")
    );
}

/// The indexer whose waiting release one RSS cycle grabs, and the rows after
/// it. `resting` is in failure backoff.
async fn rss_grab_from_two_indexers(resting: Option<&str>) -> (String, Vec<PendingRelease>) {
    let pending_releases = Arc::new(TrackingPendingReleaseRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user, _, repos) = bootstrap_with_acquisition_tracking_and_indexer_and_repos(
        Arc::new(StubDownloadClient::default()),
        Arc::new(TrackingDownloadSubmissionRepo::default()),
        pending_releases.clone(),
        wanted_items.clone(),
        Arc::new(MockIndexerClient),
    );
    repos
        .indexer_configs
        .create(synthetic_direct_nab_indexer_config(
            "second-indexer",
            "newznab",
        ))
        .await
        .expect("add a second indexer");
    if let Some(resting) = resting {
        repos
            .indexer_configs
            .set_system_backoff(
                resting,
                crate::ports::IndexerSystemBackoff {
                    disabled_until: Utc::now() + chrono::Duration::hours(1),
                    escalation_level: 1,
                },
            )
            .await
            .expect("back the indexer off");
    }
    let (title, wanted_id) =
        seed_movie_wanted_for_acquisition(&app, &user, &wanted_items, "Resting Harbor", 2024).await;
    for (indexer_id, group) in [("acquisition-indexer", "ONE"), ("second-indexer", "TWO")] {
        pending_releases
            .insert_pending_release(&PendingRelease {
                indexer_id: Some(indexer_id.to_string()),
                release_guid: Some(format!("resting-{indexer_id}")),
                release_identity: format!("guid:{indexer_id}:resting-{indexer_id}"),
                ..pending_movie_release(
                    &wanted_id,
                    &title,
                    &format!("Resting.Harbor.2024.1080p.WEB-DL-{group}"),
                    PendingReleaseStatus::Waiting,
                )
            })
            .await
            .expect("park the release");
    }

    let report = app.run_scheduled_rss_sync().await.expect("RSS sync");

    assert_eq!(report.releases_grabbed, 1, "{report:?}");
    let rows = pending_releases.store.lock().await.clone();
    let grabbed = rows
        .iter()
        .find(|row| row.status == PendingReleaseStatus::Grabbed)
        .and_then(|row| row.indexer_id.clone())
        .expect("one row was grabbed");
    (grabbed, rows)
}
