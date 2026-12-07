use super::*;

async fn rejection_fixture() -> (
    AppUseCase,
    Title,
    AcquisitionScopeState,
    Arc<TrackingDownloadSubmissionRepo>,
    Arc<TrackingAcquisitionScopeStateRepo>,
    Arc<RecordingScopeIndexerCoverageRepo>,
    scryer_domain::CompletedDownload,
) {
    let download_client = Arc::new(StubDownloadClient::default());
    let download_submissions = Arc::new(TrackingDownloadSubmissionRepo::default());
    let pending_releases = Arc::new(TrackingPendingReleaseRepo::default());
    let wanted_items = Arc::new(TrackingAcquisitionScopeStateRepo::default());
    let (app, user) = bootstrap_with_acquisition_tracking(
        download_client,
        download_submissions.clone(),
        pending_releases,
        wanted_items.clone(),
    );
    let coverage = Arc::new(RecordingScopeIndexerCoverageRepo::default());
    let app = app
        .with_test_overrides(|builder| builder.with_scope_indexer_coverage_store(coverage.clone()));
    let title = app
        .add_title(
            &user,
            NewTitle {
                name: "Rejected Import Coverage".into(),
                facet: MediaFacet::Movie,
                monitored: true,
                tags: vec![],
                external_ids: vec![],
                min_availability: None,
                ..Default::default()
            },
        )
        .await
        .expect("create title");
    let wanted = AcquisitionScopeState {
        id: Id::new().0,
        title_id: title.id.clone(),
        title_name: Some(title.name.clone()),
        title_slug: title.slug.clone(),
        title_facet: Some("movie".to_string()),
        library_id: Some(title.library_id.clone()),
        library_name: None,
        library_slug: None,
        episode_id: None,
        collection_id: None,
        series_movie_link_id: None,
        season_number: None,
        episode_number: None,
        media_type: "movie".to_string(),
        last_search_at: None,
        status: AcquisitionScopeStatus::Grabbed,
        grabbed_release: Some("Rejected.Import.Coverage.2024.1080p.WEB-DL".to_string()),
        landed_bar: None,
        latest_release_decision: None,
        mismatch_recovery_eligible: false,
        created_at: Utc::now().to_rfc3339(),
        updated_at: Utc::now().to_rfc3339(),
    };
    wanted_items
        .upsert_acquisition_scope_state(&wanted)
        .await
        .expect("seed wanted scope");
    let scope_key = format!("title:{}", title.id);
    for indexer_id in ["indexer-a", "indexer-b"] {
        coverage
            .record_coverage(&scope_key, "movie", indexer_id, "fp")
            .await
            .expect("seed coverage");
    }
    let completed = completed_download_fixture_item(
        "rejected-import-job",
        &title.id,
        "Rejected.Import.Coverage.2024.1080p.WEB-DL",
        "/downloads/rejected-import",
    );

    (
        app,
        title,
        wanted,
        download_submissions,
        wanted_items,
        coverage,
        completed,
    )
}

async fn reject_import(
    app: &AppUseCase,
    title: &Title,
    completed: &scryer_domain::CompletedDownload,
) {
    try_reject_import(app, title, completed)
        .await
        .expect("rejection recorded");
}

async fn try_reject_import(
    app: &AppUseCase,
    title: &Title,
    completed: &scryer_domain::CompletedDownload,
) -> AppResult<()> {
    crate::post_download_gate::reject_source_file_before_import(
        app,
        crate::domain_events::DomainEventActor::system(),
        title,
        &completed.name,
        std::path::Path::new("/downloads/rejected-import/video.mkv"),
        crate::post_download_gate::BlocklistAttribution::default(),
        None,
        &crate::post_download_gate::ImportedFileRejection {
            message: "required audio language is missing".to_string(),
            recycle_reason: "language_mismatch",
            skip_reason: Some(ImportSkipReason::PolicyMismatch),
            blocking_rule_codes: vec!["language_mismatch".to_string()],
        },
        Some(completed),
    )
    .await
}

/// fork (P56 F7r): a blocklist write error fails the rejection before any other
/// side effect, so the import pass retries with the scope still Grabbed; the
/// clean retry then writes the row, the attempt and the event once each.
#[tokio::test]
async fn rejected_import_blocklist_write_error_fails_the_pass_without_side_effects() {
    let (mut app, title, wanted, _download_submissions, wanted_items, _coverage, completed) =
        rejection_fixture().await;
    let blocklist = Arc::new(MockBlocklistRepo::default());
    app.services.workflow.blocklist_repo = blocklist.clone();
    let recorded = || async {
        let rejected_events = app
            .services
            .events
            .domain_events
            .list(&DomainEventFilter {
                title_id: Some(title.id.clone()),
                ..Default::default()
            })
            .await
            .unwrap()
            .iter()
            .filter(|event| matches!(event.payload, DomainEventPayload::ImportRejected(_)))
            .count();
        let failed_attempts = app
            .services
            .workflow
            .release_attempts
            .list_failed_release_signatures_for_title(&title.id, 10)
            .await
            .unwrap()
            .len();
        let scope = wanted_items
            .get_acquisition_scope_state_by_id(&wanted.id)
            .await
            .unwrap()
            .unwrap()
            .status;
        (
            blocklist.entries.lock().await.len(),
            failed_attempts,
            rejected_events,
            scope,
        )
    };

    blocklist
        .fail_writes
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(try_reject_import(&app, &title, &completed).await.is_err());
    assert_eq!(recorded().await, (0, 0, 0, AcquisitionScopeStatus::Grabbed));

    blocklist
        .fail_writes
        .store(false, std::sync::atomic::Ordering::SeqCst);
    try_reject_import(&app, &title, &completed)
        .await
        .expect("clean retry records the rejection");
    assert_eq!(recorded().await, (1, 1, 1, AcquisitionScopeStatus::Wanted));
}

#[tokio::test]
async fn rejected_import_keeps_coverage_and_reopens_for_the_saved_results_walk() {
    let (app, title, wanted, download_submissions, wanted_items, coverage, completed) =
        rejection_fixture().await;
    let collection_id = "import-rejection-pack";
    let pack_scope_key = format!("collection:{collection_id}");
    for indexer_id in ["indexer-a", "indexer-b"] {
        coverage
            .record_coverage(&pack_scope_key, "series", indexer_id, "fp")
            .await
            .expect("seed season-pack coverage");
    }
    download_submissions
        .record_submission(DownloadSubmission {
            download_id: scryer_domain::download_identity::DownloadId::new(),
            title_id: title.id.clone(),
            purpose: crate::DownloadSubmissionPurpose::Standard,
            facet: "movie".to_string(),
            download_client_id: Some(completed.client_id.clone()),
            download_client_type: completed.client_type.clone(),
            download_client_item_id: completed.download_client_item_id.clone(),
            source_hint: None,
            source_provider_id: Some("indexer-a".to_string()),
            source_provider_name: None,
            source_kind: None,
            source_title: Some(completed.name.clone()),
            info_hash: None,
            release_size_bytes: None,
            request_signature: None,
            scope: SubmissionScope::Collection {
                collection_id: collection_id.to_string(),
            },
            release_listing_json: None,
        })
        .await
        .expect("record attributed submission");

    reject_import(&app, &title, &completed).await;

    // A burned import never touches coverage: the scope is re-opened under its
    // existing coverage and the cursor walks the saved search results instead
    // of re-querying the indexer.
    let scope_key = format!("title:{}", title.id);
    for key in [&scope_key, &pack_scope_key] {
        let mut covered = coverage.indexers_for_scope(key).await;
        covered.sort();
        assert_eq!(
            covered,
            vec!["indexer-a".to_string(), "indexer-b".to_string()],
            "coverage for {key} must survive the rejection"
        );
    }
    assert_eq!(
        wanted_items
            .get_acquisition_scope_state_by_id(&wanted.id)
            .await
            .expect("load wanted scope")
            .expect("wanted scope exists")
            .status,
        AcquisitionScopeStatus::Wanted
    );
    assert_eq!(
        app.services
            .workflow
            .blocklist_repo
            .list_for_title(&title.id, 10)
            .await
            .expect("list blocklist")
            .len(),
        1
    );
}

#[tokio::test]
async fn rejected_import_without_submission_keeps_scope_coverage() {
    let (app, title, wanted, _download_submissions, wanted_items, coverage, completed) =
        rejection_fixture().await;

    reject_import(&app, &title, &completed).await;

    let scope_key = format!("title:{}", title.id);
    // Even without an attributable submission the coverage stays: a failure
    // is never a reason to re-query an indexer.
    assert!(
        !coverage.indexers_for_scope(&scope_key).await.is_empty(),
        "coverage survives an unattributed rejection"
    );
    assert_eq!(
        wanted_items
            .get_acquisition_scope_state_by_id(&wanted.id)
            .await
            .expect("load wanted scope")
            .expect("wanted scope exists")
            .status,
        AcquisitionScopeStatus::Wanted
    );
    assert_eq!(
        app.services
            .workflow
            .blocklist_repo
            .list_for_title(&title.id, 10)
            .await
            .expect("list blocklist")
            .len(),
        1
    );
}

/// fork (P66): a retried gate pass can reach its rejection long after a
/// restart, when the handled-failure sweep has reopened the scope and a new
/// grab holds it. It reopens only a scope its own download still holds: one
/// Grabbed on it, or on a grab record that names no download; not one Grabbed
/// on another download, nor a Completed one.
#[tokio::test]
async fn rejected_import_reopens_only_a_scope_its_download_still_holds() {
    let (mut app, title, wanted, _download_submissions, wanted_items, _coverage, completed) =
        rejection_fixture().await;
    let registry = Arc::new(FixtureDownloadRegistry::default());
    app.services.workflow.download_registry = registry.clone();
    let own = scryer_domain::download_identity::DownloadId::new();
    registry
        .bind(
            ClientJobLocator::new(
                Some(completed.client_id.as_str()),
                &completed.client_type,
                &completed.download_client_item_id,
            ),
            own,
        )
        .await;
    let record = |download_id: scryer_domain::download_identity::DownloadId| {
        Some(
            serde_json::json!({
                "title": completed.name,
                "download_id": download_id.to_string(),
            })
            .to_string(),
        )
    };
    let other = scryer_domain::download_identity::DownloadId::new();
    for (status, grabbed_release, expected, case) in [
        (
            AcquisitionScopeStatus::Grabbed,
            record(other),
            AcquisitionScopeStatus::Grabbed,
            "re-grabbed on another download",
        ),
        (
            AcquisitionScopeStatus::Completed,
            None,
            AcquisitionScopeStatus::Completed,
            "completed by another download",
        ),
        (
            AcquisitionScopeStatus::Grabbed,
            record(own),
            AcquisitionScopeStatus::Wanted,
            "still grabbed on this download",
        ),
        (
            AcquisitionScopeStatus::Grabbed,
            wanted.grabbed_release.clone(),
            AcquisitionScopeStatus::Wanted,
            "a grab record naming no download",
        ),
    ] {
        let mut scope = wanted.clone();
        scope.status = status;
        scope.grabbed_release = grabbed_release;
        wanted_items
            .upsert_acquisition_scope_state(&scope)
            .await
            .expect("seed scope");
        reject_import(&app, &title, &completed).await;
        assert_eq!(
            wanted_items
                .get_acquisition_scope_state_by_id(&wanted.id)
                .await
                .expect("load scope")
                .expect("scope exists")
                .status,
            expected,
            "{case}"
        );
    }
}

/// fork (P66 review): the gate's failure guard and the handled-failure
/// sweep's can be keyed on different names (route a2'), so they do not
/// exclude each other. A grab that lands between the gate's read of a scope
/// its download holds and its reopen is kept: the reopen compares and sets.
#[tokio::test]
async fn rejected_import_keeps_a_scope_re_grabbed_after_its_read() {
    let (mut app, title, wanted, _download_submissions, wanted_items, _coverage, completed) =
        rejection_fixture().await;
    let registry = Arc::new(FixtureDownloadRegistry::default());
    app.services.workflow.download_registry = registry.clone();
    let own = scryer_domain::download_identity::DownloadId::new();
    registry
        .bind(
            ClientJobLocator::new(
                Some(completed.client_id.as_str()),
                &completed.client_type,
                &completed.download_client_item_id,
            ),
            own,
        )
        .await;
    let record = |download_id: scryer_domain::download_identity::DownloadId| {
        Some(
            serde_json::json!({
                "title": completed.name,
                "download_id": download_id.to_string(),
            })
            .to_string(),
        )
    };
    let mut scope = wanted.clone();
    scope.grabbed_release = record(own);
    wanted_items
        .upsert_acquisition_scope_state(&scope)
        .await
        .expect("seed scope");
    let mut re_grabbed = scope.clone();
    re_grabbed.grabbed_release = record(scryer_domain::download_identity::DownloadId::new());
    *wanted_items.replace_after_read.lock().await = Some(re_grabbed.clone());

    reject_import(&app, &title, &completed).await;

    assert!(
        wanted_items.replace_after_read.lock().await.is_none(),
        "the gate read the scope"
    );
    let stored = wanted_items
        .get_acquisition_scope_state_by_id(&wanted.id)
        .await
        .expect("load scope")
        .expect("scope exists");
    assert_eq!(stored.status, AcquisitionScopeStatus::Grabbed);
    assert_eq!(stored.grabbed_release, re_grabbed.grabbed_release);
}

/// fork (P66 review): with the download in hand the gate keys its row on that
/// download's own hash, never on another submission's of the same name (an
/// older grab of the title under the client's name): the sweep matches this
/// download's hash. A usenet job's id is no hash, even one that filters to
/// 40 hex digits.
#[tokio::test]
async fn rejected_download_is_blocklisted_by_its_own_hash_only() {
    let hash = "0123456789abcdef0123456789abcdef01234567";
    let other_hash = "fedcba9876543210fedcba9876543210fedcba98";
    for (client_type, item_id, expected, case) in [
        ("qbittorrent", hash, Some(hash), "torrent"),
        ("sabnzbd", other_hash, None, "usenet"),
    ] {
        let (mut app, title, _wanted, download_submissions, _wanted_items, _coverage, mut completed) =
            rejection_fixture().await;
        let blocklist = Arc::new(MockBlocklistRepo::default());
        app.services.workflow.blocklist_repo = blocklist.clone();
        download_submissions
            .name_hash_lookup
            .store(true, std::sync::atomic::Ordering::SeqCst);
        download_submissions.store.lock().await.push(DownloadSubmission {
            download_id: scryer_domain::download_identity::DownloadId::new(),
            title_id: title.id.clone(),
            purpose: crate::DownloadSubmissionPurpose::Standard,
            facet: "movie".to_string(),
            download_client_id: Some("primary".to_string()),
            download_client_type: "qbittorrent".to_string(),
            download_client_item_id: other_hash.to_string(),
            source_hint: None,
            source_provider_id: Some("indexer-a".to_string()),
            source_provider_name: None,
            source_kind: None,
            source_title: Some(completed.name.clone()),
            info_hash: Some(other_hash.to_string()),
            release_size_bytes: None,
            request_signature: None,
            scope: SubmissionScope::Title,
            release_listing_json: None,
        });
        completed.client_type = client_type.to_string();
        completed.download_client_item_id = item_id.to_string();
        completed.download_id = None;

        reject_import(&app, &title, &completed).await;

        let entries = blocklist.entries.lock().await;
        assert_eq!(entries.len(), 1, "{case}");
        assert_eq!(entries[0].info_hash.as_deref(), expected, "{case}");
    }
}

/// fork (P66): with no grab row the gate's row has no grab-time hash; it takes
/// the rejected torrent's own, which the handled-failure sweep reads from the
/// download's binding (route a2').
#[tokio::test]
async fn rejected_torrent_without_grab_row_is_blocklisted_by_its_hash() {
    let (mut app, title, _wanted, _download_submissions, _wanted_items, _coverage, mut completed) =
        rejection_fixture().await;
    let blocklist = Arc::new(MockBlocklistRepo::default());
    app.services.workflow.blocklist_repo = blocklist.clone();
    let hash = "0123456789abcdef0123456789abcdef01234567";
    completed.client_type = "qbittorrent".to_string();
    completed.download_client_item_id = hash.to_uppercase();

    reject_import(&app, &title, &completed).await;

    let entries = blocklist.entries.lock().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].info_hash.as_deref(), Some(hash));
}
