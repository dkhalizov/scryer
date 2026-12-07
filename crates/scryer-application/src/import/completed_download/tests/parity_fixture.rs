//! fork (P53): test seam. The public face of this module's fixture for the
//! integration tests in tests/, reached as
//! `scryer_application::parity_support::completed_download`. Built only with
//! the `parity-support` feature or under cfg(test).

use super::*;

/// An app on this fixture's in-memory repositories: `titles`, `collections`
/// and `episodes` as the catalogue, a download client that serves
/// `completed`, and `submissions` as the grab-history rows.
pub fn app(
    titles: Vec<Title>,
    collections: Vec<Collection>,
    episodes: Vec<Episode>,
    completed: Vec<CompletedDownload>,
    submissions: Vec<(DownloadSubmission, DownloadSubmissionIdentity)>,
) -> AppUseCase {
    build_app_with_download_client_configs_and_submissions(
        titles,
        collections,
        episodes,
        vec![],
        Arc::new(TestDownloadClient {
            completed_downloads: Arc::new(Mutex::new(completed)),
            ..TestDownloadClient::default()
        }),
        Arc::new(NullDownloadClientConfigRepository),
        Arc::new(TestDownloadSubmissionRepo {
            rows: Arc::new(Mutex::new(submissions)),
            ..TestDownloadSubmissionRepo::default()
        }),
    )
}

/// A title rooted at `/data/test`.
pub fn title(id: &str, name: &str, facet: MediaFacet) -> Title {
    build_title(id, name, facet)
}

/// A season collection of `title_id`.
pub fn collection(id: &str, title_id: &str, season: &str) -> Collection {
    build_collection(id, title_id, season)
}

/// An episode of `collection_id`.
pub fn episode(
    id: &str,
    title_id: &str,
    collection_id: &str,
    season_number: &str,
    episode_number: &str,
) -> Episode {
    build_episode(
        id,
        title_id,
        collection_id,
        season_number,
        episode_number,
        None,
    )
}

/// A Scryer-origin tracked download on client `client-1` (item `dl-1`):
/// state Downloading, client state Completed, matched by submission.
pub fn tracked_download(title_id: &str, facet: &str, release_title: &str) -> TrackedDownload {
    build_tracked_download(title_id, facet, release_title)
}

/// The client's completed-download record for item `dl-1` on `client-1`.
pub fn completed_download(name: &str, dest_dir: &str, category: Option<&str>) -> CompletedDownload {
    build_completed_download(name, dest_dir, category)
}

// ---- torrent area (P53, ledger torrent-4/5/6/18) ----------------------------

/// What [`world`] starts from. Every field defaults to empty.
#[derive(Default)]
pub struct WorldSeed {
    pub titles: Vec<Title>,
    pub collections: Vec<Collection>,
    pub episodes: Vec<Episode>,
    pub artifacts: Vec<ImportArtifact>,
    pub submissions: Vec<(DownloadSubmission, DownloadSubmissionIdentity)>,
    /// Acquisition scope rows ("wanted items"), e.g. a `Grabbed` one.
    pub scope_rows: Vec<crate::AcquisitionScopeState>,
}

/// An app whose domain events, blocklist, scope states and tracked-state
/// markers can be read back. The download registry resolves an observation by
/// its wire token, so `TrackedDownloadService::track` accepts items that carry
/// one.
pub struct World {
    pub app: AppUseCase,
    events: Arc<TestDomainEventRepo>,
    blocklist: Arc<RecordingBlocklist>,
    scopes: Arc<RecordingScopeStates>,
    submissions: Arc<TestDownloadSubmissionRepo>,
}

pub fn world(seed: WorldSeed) -> World {
    let events = Arc::new(TestDomainEventRepo::default());
    let blocklist = Arc::new(RecordingBlocklist::default());
    let scopes = Arc::new(RecordingScopeStates {
        rows: Mutex::new(seed.scope_rows),
    });
    let submissions = Arc::new(TestDownloadSubmissionRepo {
        rows: Arc::new(Mutex::new(seed.submissions)),
        ..TestDownloadSubmissionRepo::default()
    });
    let services = AppServices::builder(
        Arc::new(TestTitleRepo {
            titles: Arc::new(Mutex::new(seed.titles)),
            fail_matching: false,
        }),
        Arc::new(TestShowRepo {
            collections: Arc::new(Mutex::new(seed.collections)),
            episodes: Arc::new(Mutex::new(seed.episodes)),
            series_movie_links: Arc::new(Mutex::new(Vec::new())),
        }),
        Arc::new(NullUserRepository),
        Arc::new(TestIndexerConfigRepo),
        Arc::new(NullIndexerClient),
        Arc::new(NullDownloadClient),
        Arc::new(NullDownloadClientConfigRepository),
        Arc::new(NullReleaseAttemptRepository),
        Arc::new(crate::null_repositories::NullSettingsRepository),
        Arc::new(TestQualityProfileRepo),
        String::new(),
    )
    .with_domain_events(events.clone())
    .with_import_artifacts(Arc::new(TestImportArtifactRepo {
        artifacts: Arc::new(Mutex::new(seed.artifacts)),
    }))
    .with_download_submissions(submissions.clone())
    .with_download_registry(Arc::new(WireTokenRegistry))
    .with_blocklist_repo(blocklist.clone())
    .with_acquisition_scope_states(scopes.clone())
    .build_partial_for_tests();
    let app = AppUseCase::new(
        services,
        JwtAuthConfig {
            issuer: "test".to_string(),
            jwt_signing_salt: "test-salt".to_string(),
        },
        Arc::new(test_facet_registry()),
    );
    World {
        app,
        events,
        blocklist,
        scopes,
        submissions,
    }
}

/// One `DownloadFailed` domain event, as far as the parity tests read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedEvent {
    pub title_id: Option<String>,
    pub client_id: Option<String>,
    pub download_id: Option<String>,
    pub reason: Option<String>,
}

impl World {
    /// Every `DownloadFailed` event appended so far.
    pub async fn failed_events(&self) -> Vec<FailedEvent> {
        self.events
            .events
            .lock()
            .await
            .iter()
            .filter_map(|event| match &event.payload {
                scryer_domain::DomainEventPayload::DownloadFailed(data) => Some(FailedEvent {
                    title_id: event.title_id.clone(),
                    client_id: data.client_id.clone(),
                    download_id: data.download_id.clone(),
                    reason: data.reason.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    /// `(title_id, release_name, reason)` of every blocklist row written.
    pub async fn blocklisted(&self) -> Vec<(String, String, Option<String>)> {
        self.blocklist.entries.lock().await.clone()
    }

    /// Status (`wanted`, `grabbed`, ...) of one scope row.
    pub async fn scope_status(&self, id: &str) -> Option<String> {
        self.scopes
            .rows
            .lock()
            .await
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.status.as_str().to_string())
    }

    /// fork (P66): whether a failure pass asked for a re-search (outcome
    /// `Reopened`). A record-only failure also leaves the scope `wanted`, so
    /// the status alone cannot tell the two apart.
    pub fn research_requested(&self) -> bool {
        self.app
            .runtime
            .acquisition
            .scope_reopened_since_walk
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Every durable tracked-state marker written for a client job locator
    /// (`update_tracked_state`), as `(client_item_id, state)`.
    pub async fn tracked_state_markers(&self) -> Vec<(String, String)> {
        self.submissions
            .tracked_states
            .lock()
            .await
            .iter()
            .map(|(locator, state)| (locator.item_id.clone(), state.clone()))
            .collect()
    }

    /// Seed the durable marker the restart recovery reads for a canonical
    /// download (what a previous run's import left behind).
    pub async fn seed_canonical_tracked_state(
        &self,
        download_id: scryer_domain::download_identity::DownloadId,
        state: &str,
    ) {
        self.submissions
            .identity_tracked_states
            .lock()
            .await
            .push((format!("canonical:{download_id}"), state.to_string()));
    }
}

/// A grab on record for the fixture's tracked download (client-1 / nzbget /
/// dl-1): `title_id`, `facet`, the release name Scryer grabbed, the indexer,
/// the purpose and the scope.
pub fn submission(
    title_id: &str,
    facet: &str,
    source_title: &str,
    indexer: Option<&str>,
    purpose: crate::DownloadSubmissionPurpose,
    scope: crate::SubmissionScope,
) -> (DownloadSubmission, DownloadSubmissionIdentity) {
    submission_on("nzbget", "dl-1", title_id, facet, source_title, indexer, purpose, scope)
}

/// [`submission`] for any client type and item id on client-1.
#[allow(clippy::too_many_arguments)]
pub fn submission_on(
    client_type: &str,
    client_item_id: &str,
    title_id: &str,
    facet: &str,
    source_title: &str,
    indexer: Option<&str>,
    purpose: crate::DownloadSubmissionPurpose,
    scope: crate::SubmissionScope,
) -> (DownloadSubmission, DownloadSubmissionIdentity) {
    let download_id = scryer_domain::download_identity::DownloadId::new();
    (
        DownloadSubmission {
            download_id,
            title_id: title_id.to_string(),
            purpose,
            facet: facet.to_string(),
            download_client_id: Some("client-1".to_string()),
            download_client_type: client_type.to_string(),
            download_client_item_id: client_item_id.to_string(),
            source_hint: None,
            source_provider_id: None,
            source_provider_name: indexer.map(str::to_string),
            source_kind: None,
            source_title: Some(source_title.to_string()),
            info_hash: None,
            release_size_bytes: None,
            request_signature: None,
            scope,
            release_listing_json: None,
        },
        DownloadSubmissionIdentity {
            download_id: Some(download_id.to_wire()),
        },
    )
}

/// A scope row for `title_id` (and `episode_id`) in `Grabbed` state, holding
/// the release `grabbed_title`.
pub fn grabbed_scope_row(
    id: &str,
    title_id: &str,
    episode_id: Option<&str>,
    grabbed_title: &str,
) -> crate::AcquisitionScopeState {
    crate::AcquisitionScopeState {
        id: id.to_string(),
        title_id: title_id.to_string(),
        title_name: None,
        title_slug: None,
        title_facet: None,
        library_id: None,
        library_name: None,
        library_slug: None,
        episode_id: episode_id.map(str::to_string),
        collection_id: None,
        series_movie_link_id: None,
        season_number: None,
        episode_number: None,
        media_type: if episode_id.is_some() { "episode" } else { "movie" }.to_string(),
        last_search_at: None,
        status: crate::AcquisitionScopeStatus::Grabbed,
        grabbed_release: Some(serde_json::json!({ "title": grabbed_title }).to_string()),
        landed_bar: None,
        latest_release_decision: None,
        mismatch_recovery_eligible: false,
        created_at: Utc::now().to_rfc3339(),
        updated_at: Utc::now().to_rfc3339(),
    }
}

/// An import-artifact row of the fixture's download (client-1 / nzbget / dl-1)
/// for `title-1`: `result` is `imported`, `rejected`, `ignored`, ...
pub fn artifact(episode_id: Option<&str>, file_name: &str, result: &str) -> ImportArtifact {
    build_artifact_with_result("dl-1", episode_id, file_name, result)
}

/// The app of `build_app`: `verify_import` and friends read these rows.
pub fn app_with_artifacts(
    titles: Vec<Title>,
    collections: Vec<Collection>,
    episodes: Vec<Episode>,
    artifacts: Vec<ImportArtifact>,
) -> AppUseCase {
    build_app(titles, collections, episodes, artifacts)
}

#[derive(Default)]
struct RecordingBlocklist {
    entries: Mutex<Vec<(String, String, Option<String>)>>,
    keys: Mutex<Vec<(String, String, String)>>,
}

#[async_trait]
impl crate::BlocklistRepository for RecordingBlocklist {
    async fn block(&self, entry: &crate::NewBlocklistEntry) -> AppResult<bool> {
        let key = (
            entry.title_id.clone(),
            entry.indexer_id.clone(),
            entry.release_name.clone(),
        );
        let mut keys = self.keys.lock().await;
        if keys.contains(&key) {
            return Ok(false);
        }
        keys.push(key);
        self.entries.lock().await.push((
            entry.title_id.clone(),
            entry.release_name.clone(),
            entry.reason.clone(),
        ));
        Ok(true)
    }

    async fn list_for_title(
        &self,
        _title_id: &str,
        _limit: usize,
    ) -> AppResult<Vec<crate::BlocklistEntry>> {
        Ok(Vec::new())
    }

    async fn list_all(
        &self,
        _limit: usize,
        _offset: usize,
    ) -> AppResult<(Vec<crate::BlocklistEntry>, i64)> {
        Ok((Vec::new(), 0))
    }

    async fn get(&self, _id: &str) -> AppResult<Option<crate::BlocklistEntry>> {
        Ok(None)
    }

    async fn is_blocked(
        &self,
        title_id: &str,
        indexer_id: &str,
        release_name: &str,
        _info_hash: Option<&str>,
    ) -> AppResult<bool> {
        Ok(self.keys.lock().await.contains(&(
            title_id.to_string(),
            indexer_id.to_string(),
            release_name.to_string(),
        )))
    }

    async fn remove(&self, _id: &str) -> AppResult<()> {
        Ok(())
    }

    async fn delete_for_title(&self, _title_id: &str) -> AppResult<()> {
        Ok(())
    }

    async fn delete_for_indexer(&self, _indexer_id: &str) -> AppResult<()> {
        Ok(())
    }
}

struct RecordingScopeStates {
    rows: Mutex<Vec<crate::AcquisitionScopeState>>,
}

#[async_trait]
impl crate::AcquisitionScopeStateRepository for RecordingScopeStates {
    async fn upsert_acquisition_scope_state(
        &self,
        item: &crate::AcquisitionScopeState,
    ) -> AppResult<String> {
        let mut rows = self.rows.lock().await;
        match rows.iter_mut().find(|row| row.id == item.id) {
            Some(existing) => *existing = item.clone(),
            None => rows.push(item.clone()),
        }
        Ok(item.id.clone())
    }

    async fn update_acquisition_scope_status(
        &self,
        id: &str,
        status: &str,
        last_search_at: Option<&str>,
        grabbed_release: Option<&str>,
    ) -> AppResult<()> {
        let mut rows = self.rows.lock().await;
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .ok_or_else(|| AppError::NotFound(format!("wanted item {id}")))?;
        row.status = crate::AcquisitionScopeStatus::parse(status)
            .ok_or_else(|| AppError::Repository(format!("invalid wanted status {status}")))?;
        row.last_search_at = last_search_at.map(str::to_string);
        row.grabbed_release = grabbed_release.map(str::to_string);
        Ok(())
    }

    async fn record_acquisition_scope_search_attempt(
        &self,
        _id: &str,
        _last_search_at: &str,
    ) -> AppResult<()> {
        Ok(())
    }

    async fn get_acquisition_scope_state_for_title(
        &self,
        title_id: &str,
        episode_id: Option<&str>,
    ) -> AppResult<Option<crate::AcquisitionScopeState>> {
        Ok(self
            .rows
            .lock()
            .await
            .iter()
            .find(|row| row.title_id == title_id && row.episode_id.as_deref() == episode_id)
            .cloned())
    }

    async fn delete_acquisition_scope_states_for_title(&self, _title_id: &str) -> AppResult<()> {
        Ok(())
    }

    async fn delete_acquisition_scope_states_for_collection(
        &self,
        _collection_id: &str,
    ) -> AppResult<()> {
        Ok(())
    }

    async fn delete_acquisition_scope_states_for_series_movie_link(
        &self,
        _series_movie_link_id: &str,
    ) -> AppResult<()> {
        Ok(())
    }

    async fn delete_acquisition_scope_states_for_episode(&self, _episode_id: &str) -> AppResult<()> {
        Ok(())
    }

    async fn insert_release_decision(&self, decision: &crate::ReleaseDecision) -> AppResult<String> {
        Ok(decision.id.clone())
    }

    async fn get_acquisition_scope_state_by_id(
        &self,
        id: &str,
    ) -> AppResult<Option<crate::AcquisitionScopeState>> {
        Ok(self.rows.lock().await.iter().find(|row| row.id == id).cloned())
    }

    async fn list_acquisition_scope_states(
        &self,
        query: crate::AcquisitionScopeStatesQuery,
    ) -> AppResult<Vec<crate::AcquisitionScopeState>> {
        Ok(self
            .rows
            .lock()
            .await
            .iter()
            .filter(|row| query.title_id.as_deref().is_none_or(|id| row.title_id == id))
            .cloned()
            .collect())
    }

    async fn count_acquisition_scope_states(
        &self,
        query: crate::AcquisitionScopeStatesQuery,
    ) -> AppResult<i64> {
        Ok(self.list_acquisition_scope_states(query).await?.len() as i64)
    }

    async fn list_release_decisions_for_title(
        &self,
        _title_id: &str,
        _limit: i64,
        _offset: i64,
    ) -> AppResult<Vec<crate::ReleaseDecision>> {
        Ok(Vec::new())
    }

    async fn list_release_decisions_for_acquisition_scope_state(
        &self,
        _wanted_item_id: &str,
        _limit: i64,
        _offset: i64,
    ) -> AppResult<Vec<crate::ReleaseDecision>> {
        Ok(Vec::new())
    }

    async fn count_release_decisions_for_title(&self, _title_id: &str) -> AppResult<i64> {
        Ok(0)
    }

    async fn count_release_decisions_for_acquisition_scope_state(
        &self,
        _wanted_item_id: &str,
    ) -> AppResult<i64> {
        Ok(0)
    }
}

/// Resolves an observation to the canonical download its wire token (or, for a
/// token-less item, its observed name) names.
struct WireTokenRegistry;

#[async_trait]
impl crate::DownloadRegistryRepository for WireTokenRegistry {
    async fn resolve_observation(
        &self,
        observation: &crate::ObservedClientJob,
    ) -> AppResult<crate::ObservationResolution> {
        let download_id = observation
            .wire_token
            .as_deref()
            .or(observation.observed_name.as_deref())
            .and_then(scryer_domain::download_identity::DownloadId::from_wire)
            .ok_or_else(|| AppError::Repository("observation carries no token".into()))?;
        Ok(crate::ObservationResolution::Resolved {
            download_id,
            newly_foreign: false,
            attached: false,
        })
    }

    async fn load_download(
        &self,
        _: &scryer_domain::download_identity::DownloadId,
    ) -> AppResult<Option<crate::DownloadRecord>> {
        Ok(None)
    }

    async fn load_binding(
        &self,
        _: &scryer_domain::download_identity::DownloadId,
    ) -> AppResult<Option<crate::DownloadClientBindingRecord>> {
        Ok(None)
    }

    async fn find_active_binding_by_locator(
        &self,
        _: &ClientJobLocator,
    ) -> AppResult<Option<crate::DownloadClientBindingRecord>> {
        Ok(None)
    }

    async fn end_binding(&self, _: &scryer_domain::download_identity::DownloadId) -> AppResult<()> {
        Ok(())
    }
}
