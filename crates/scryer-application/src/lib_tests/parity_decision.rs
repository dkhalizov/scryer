//! fork (P116): test seam for the grab decisions only a whole app makes
//! (`parity_support::decision`): which titles, seasons and episodes the RSS
//! sync, an operator's search and a wanted search act on, and what becomes of a
//! delayed release whose indexer is backed off. An app on the unit tests'
//! in-memory repositories and a stub indexer that offers one matching release.
//! Built only with the `parity-support` feature or under cfg(test).

use super::*;

/// What the library holds, with no file for any of it. No episode is a movie;
/// one or more are the first episodes of season 1 of a series, by whether each
/// is monitored.
#[derive(Debug, Clone, Copy)]
pub struct Library<'a> {
    pub title_monitored: bool,
    pub season_monitored: bool,
    pub episodes: &'a [bool],
}

/// Where a delayed release stands after its delay ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delayed {
    Grabbed,
    /// Refused for now: it is judged again on the next pass.
    KeptWaiting,
    /// Refused for good.
    Dropped,
}

struct Fixture {
    app: AppUseCase,
    user: User,
    title_id: String,
    episode_ids: Vec<String>,
}

/// The app over `library`; its indexer offers the 1080p release of the movie,
/// or the one release that holds exactly the library's episodes.
async fn fixture(library: Library<'_>) -> Fixture {
    let is_movie = library.episodes.is_empty();
    let release = if is_movie {
        "Convergent.Skyline.2024.1080p.WEB-DL-GRP".to_string()
    } else {
        let episodes: String = (1..=library.episodes.len())
            .map(|number| format!("E{number:02}"))
            .collect();
        format!("Cascade.Falls.S01{episodes}.1080p.WEB-DL-GRP")
    };
    let wanted = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user) = bootstrap_with_acquisition_tracking_and_indexer(
        Arc::new(StubDownloadClient::default()),
        Arc::new(TrackingDownloadSubmissionRepo::default()),
        Arc::new(TrackingPendingReleaseRepo::default()),
        wanted.clone(),
        Arc::new(FixedReleaseIndexerClient::new(release)),
    );
    let (name, facet, year, status) = if is_movie {
        (
            "Convergent Skyline",
            MediaFacet::Movie,
            Some(2024),
            "Released",
        )
    } else {
        ("Cascade Falls", MediaFacet::Series, None, "Continuing")
    };
    let title = app
        .add_title(
            &user,
            NewTitle {
                name: name.into(),
                facet: facet.clone(),
                monitored: true,
                year,
                content_status: Some(status.into()),
                min_availability: is_movie.then(|| "announced".into()),
                ..Default::default()
            },
        )
        .await
        .expect("create title");
    wanted.remember_title_facet(&title.id, facet).await;

    let shows = &app.services.catalog.shows;
    let mut episode_ids = Vec::new();
    if !is_movie {
        let season = app
            .create_collection(
                &user,
                title.id.clone(),
                "season".into(),
                "1".into(),
                Some("Season 1".into()),
                None,
                Some("1".into()),
                Some(library.episodes.len().to_string()),
            )
            .await
            .expect("create season");
        for (index, monitored) in library.episodes.iter().enumerate() {
            let number = index + 1;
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
            shows
                .set_episodes_monitored(std::slice::from_ref(&episode.id), *monitored)
                .await
                .expect("set episode monitoring");
            episode_ids.push(episode.id);
        }
        shows
            .set_collections_monitored(std::slice::from_ref(&season.id), library.season_monitored)
            .await
            .expect("set season monitoring");
    }
    app.services
        .catalog
        .titles
        .update_monitored(&title.id, library.title_monitored)
        .await
        .expect("set title monitoring");
    Fixture {
        app,
        user,
        title_id: title.id,
        episode_ids,
    }
}

/// Whether a scheduled RSS sync grabs the offered release.
pub async fn rss_grabs(library: Library<'_>) -> bool {
    let fixture = fixture(library).await;
    let report = fixture
        .app
        .run_scheduled_rss_sync()
        .await
        .expect("run RSS sync");
    report.releases_grabbed == 1
}

/// Whether an operator's search for the movie, or for the first episode,
/// queues the offered release.
pub async fn operator_search_grabs(library: Library<'_>) -> bool {
    let fixture = fixture(library).await;
    let scope = match fixture.episode_ids.first() {
        Some(episode_id) => SubmissionScope::Episode {
            episode_id: episode_id.clone(),
        },
        None => SubmissionScope::Title,
    };
    match fixture
        .app
        .queue_best_release(
            &fixture.user,
            &fixture.title_id,
            scope,
            SubmissionConflictPolicy::Abort,
        )
        .await
    {
        Ok(outcome) => matches!(outcome, QueueDownloadOutcome::Queued(_)),
        Err(AppError::NoAutoEligibleRelease { .. }) => false,
        Err(error) => panic!("operator search failed: {error}"),
    }
}

/// How many scopes a wanted search of the title queues.
pub async fn wanted_search_targets(library: Library<'_>) -> usize {
    let fixture = fixture(library).await;
    fixture
        .app
        .trigger_title_wanted_search(
            &fixture.user,
            &fixture.title_id,
            SubmissionConflictPolicy::Abort,
        )
        .await
        .expect("trigger wanted search")
        .queued_count
}

/// A delayed release of a missing, monitored movie, once its delay ran out and
/// the RSS sync that takes such releases ran;
/// `indexer_backed_off` rests its indexer for another hour.
pub async fn delayed_release(indexer_backed_off: bool) -> Delayed {
    let pending = Arc::new(TrackingPendingReleaseRepo::default());
    let wanted = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user, _, repos) = bootstrap_with_acquisition_tracking_and_indexer_and_repos(
        Arc::new(StubDownloadClient::default()),
        Arc::new(TrackingDownloadSubmissionRepo::default()),
        pending.clone(),
        wanted.clone(),
        Arc::new(MockIndexerClient),
    );
    let indexer_id = repos
        .indexer_configs
        .store
        .lock()
        .await
        .first()
        .expect("the bootstrap seeds an indexer")
        .id
        .clone();
    if indexer_backed_off {
        repos
            .indexer_configs
            .set_system_backoff(
                &indexer_id,
                crate::ports::IndexerSystemBackoff {
                    disabled_until: Utc::now() + chrono::Duration::hours(1),
                    escalation_level: 1,
                },
            )
            .await
            .expect("back the indexer off");
    }
    let (title, wanted_id) =
        seed_movie_wanted_for_acquisition(&app, &user, &wanted, "Convergent Skyline", 2024).await;
    let mut release = pending_movie_release(
        &wanted_id,
        &title,
        "Convergent.Skyline.2024.1080p.WEB-DL-GRP",
        PendingReleaseStatus::Waiting,
    );
    release.indexer_id = Some(indexer_id);
    pending
        .insert_pending_release(&release)
        .await
        .expect("park release");

    app.run_scheduled_rss_sync().await.expect("run RSS sync");

    match pending
        .get_pending_release(&release.id)
        .await
        .expect("load release")
        .expect("the row exists")
        .status
    {
        PendingReleaseStatus::Grabbed => Delayed::Grabbed,
        PendingReleaseStatus::Waiting => Delayed::KeptWaiting,
        PendingReleaseStatus::Expired => Delayed::Dropped,
        other => panic!("unexpected status {other:?}"),
    }
}

/// An individually monitored episode is a target of the RSS sync, alone or in
/// a two-episode release, and of the wanted search, whatever its season says.
#[cfg(test)]
#[tokio::test]
async fn an_unmonitored_season_does_not_veto_its_monitored_episode() {
    let season_off = |episodes| Library {
        title_monitored: true,
        season_monitored: false,
        episodes,
    };
    assert!(rss_grabs(season_off(&[true])).await);
    assert!(rss_grabs(season_off(&[true, true])).await);
    assert_eq!(wanted_search_targets(season_off(&[true, false])).await, 1);
    assert!(!rss_grabs(season_off(&[false])).await);
}
