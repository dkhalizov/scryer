//! fork (P54): test seam for the maintenance deletion and fail-closed cases
//! (`parity_support::maintenance`). An app on the unit tests' in-memory
//! repositories with the maintenance stores, a temporary media root, a list
//! store, and the failure knobs the mocks already carry. Built only with the
//! `parity-support` feature or under cfg(test).

use super::*;

use crate::lib_tests::maintenance_evaluation::InMemoryMaintenanceEvaluationRepo;
use crate::lib_tests::maintenance_rules::InMemoryMaintenanceRuleRepo;
use crate::maintenance_rules::{
    MaintenanceActionDefinition, MaintenanceActionKind, MaintenanceActionSpec,
    MaintenanceRuleDraft,
};
use crate::lib_tests::media_server_signals::{StubSignalConnections, jellyfin_connection};
use scryer_domain::{
    LifecycleActionRunStatus, MaintenanceEffectArming, MaintenanceRuleState,
    MaintenanceRuleSubjectKind, MediaServerPathMapping,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering as AtomicOrdering;

/// What the rule does to a matched subject (the destructive legacy kinds).
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// `DeleteTitleAndFiles`.
    DeleteTitle,
    /// `UnmonitorScopeDeleteFiles` on an episode subject.
    UnmonitorAndDeleteFiles,
    /// fork (P59): `DeleteTitleAndFiles` that also excludes the title from
    /// every list (Maintainerr `listExclusions`).
    DeleteTitleExcludingFromLists,
}

/// The handler pass, as counts.
#[derive(Clone, Debug, Default)]
pub struct Handled {
    /// False when the whole pass returned an error (nothing more was done).
    pub completed: bool,
    /// The executor looked at a candidate: the pass aborted, or it executed,
    /// held, failed, canceled or found one already satisfied. A scenario where
    /// this is false proves nothing about "nothing was deleted".
    pub reached: bool,
    pub executed: usize,
    pub held: usize,
    pub failed: usize,
    pub canceled: usize,
    pub error: String,
}

/// One candidate's end state.
#[derive(Clone, Debug)]
pub struct CandidateEnd {
    pub subject_id: String,
    pub state: String,
    pub reason: String,
    /// `due_at - first_matched_at`.
    pub grace_seconds: i64,
}

/// A media-server double that records the folders it is asked to refresh.
#[derive(Default)]
pub(super) struct RecordingRefresh {
    pub(super) folders: std::sync::Mutex<Vec<String>>,
    pub(super) fail: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl crate::ports::ExternalIdentityVerifier for RecordingRefresh {
    async fn refresh_media_server_paths(
        &self,
        _connection: &scryer_domain::MediaServerConnection,
        paths: &[String],
    ) -> AppResult<()> {
        if self.fail.load(AtomicOrdering::SeqCst) {
            return Err(AppError::Repository("media server is offline".into()));
        }
        self.folders.lock().unwrap().extend(paths.iter().cloned());
        Ok(())
    }

    async fn verify_plex(
        &self,
        _: &str,
        _: Option<&str>,
        _: &str,
    ) -> AppResult<crate::ports::VerifiedExternalIdentity> {
        Err(AppError::Repository("not configured".into()))
    }

    async fn discover_plex_servers(&self, _: &str) -> AppResult<Vec<crate::ports::PlexServerDiscovery>> {
        Ok(Vec::new())
    }

    async fn verify_jellyfin(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<crate::ports::VerifiedExternalIdentity> {
        Err(AppError::Repository("not configured".into()))
    }

    async fn test_jellyfin_connection(&self, _: &str) -> AppResult<()> {
        Ok(())
    }

    async fn test_jellyfin_api_key(&self, _: &str, _: &str) -> AppResult<()> {
        Ok(())
    }

    async fn exchange_jellyfin_admin_api_key(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<String> {
        Ok("generated-api-key".to_string())
    }

    async fn list_jellyfin_users(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> AppResult<Vec<crate::ports::JellyfinServerUser>> {
        Ok(Vec::new())
    }

    async fn list_plex_users(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> AppResult<Vec<crate::ports::PlexServerUser>> {
        Ok(Vec::new())
    }
}

pub struct Fixture {
    app: AppUseCase,
    rules: Arc<InMemoryMaintenanceRuleRepo>,
    rule_id: std::sync::Mutex<Option<String>>,
    refresh: Arc<RecordingRefresh>,
    user: User,
    evaluation: Arc<InMemoryMaintenanceEvaluationRepo>,
    media_files: Arc<MockMediaFileRepo>,
    titles: Arc<MockTitleRepo>,
    shows: Option<Arc<MockShowRepo>>,
    lists: Arc<crate::lists::test_support::MemoryListStore>,
    spy: Option<ImportTrackingSpy>,
    root: PathBuf,
    facet: MediaFacet,
    title_id: String,
    locked_dirs: std::sync::Mutex<Vec<PathBuf>>,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    /// A fixture with show-repository failure knobs.
    pub async fn new(facet: MediaFacet, title_name: &str) -> Self {
        let (app, user, titles, shows) = bootstrap_with_title_and_show_repos();
        Self::over(app, user, titles, Some(shows), None, facet, title_name).await
    }

    /// A fixture whose download client and submission store are watched
    /// ([`Self::download_client_untouched`]); no show-repository knobs.
    pub async fn with_download_spy(facet: MediaFacet, title_name: &str) -> Self {
        let (app, user, spy) = bootstrap_import_tracking_spy();
        let titles = Arc::new(MockTitleRepo::default());
        // The spy app owns its title store; the handle below is only used for
        // read failures, which this fixture never injects.
        Self::over(app, user, titles, None, Some(spy), facet, title_name).await
    }

    async fn over(
        app: AppUseCase,
        user: User,
        titles: Arc<MockTitleRepo>,
        shows: Option<Arc<MockShowRepo>>,
        spy: Option<ImportTrackingSpy>,
        facet: MediaFacet,
        title_name: &str,
    ) -> Self {
        let rules = Arc::new(InMemoryMaintenanceRuleRepo::default());
        let evaluation = Arc::new(InMemoryMaintenanceEvaluationRepo::default());
        let media_files = Arc::new(MockMediaFileRepo::default());
        let lists = Arc::new(crate::lists::test_support::MemoryListStore::default());
        let job_runs = Arc::new(RecordingJobRunRepo::with_maintenance_action_job_receipts(
            evaluation.action_job_receipts.clone(),
        ));
        let app = app.with_test_overrides(|services| {
            services
                .with_maintenance_rule_set_store(rules.clone())
                .with_maintenance_evaluation_store(evaluation.clone())
                .with_media_files(media_files.clone())
                .with_job_runs(job_runs.clone())
                .with_list_store(lists.clone())
        });
        // The spy bootstrap does not persist the administrator's grants the way
        // `bootstrap` does; a title delete reloads them.
        app.services
            .catalog
            .libraries
            .set_app_permission_mask_for_user(&user.id, user.authorization.app)
            .await
            .expect("persist fixture administrator permissions");
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("library");
        std::fs::create_dir_all(&root).expect("create media root");
        update_default_library_roots(
            &app,
            &user,
            facet.clone(),
            vec![build_root_folder_entry(&root, true)],
        )
        .await
        .expect("save media root");
        let title = app
            .add_title(
                &user,
                NewTitle {
                    name: title_name.to_string(),
                    facet: facet.clone(),
                    monitored: true,
                    tags: vec![],
                    external_ids: vec![],
                    ..Default::default()
                },
            )
            .await
            .expect("create title");
        Self {
            app,
            user,
            rules,
            rule_id: std::sync::Mutex::new(None),
            refresh: Arc::new(RecordingRefresh::default()),
            evaluation,
            media_files,
            titles,
            shows,
            lists,
            spy,
            root,
            facet,
            title_id: title.id,
            locked_dirs: std::sync::Mutex::new(Vec::new()),
            _tmp: tmp,
        }
    }

    pub fn title_id(&self) -> &str {
        &self.title_id
    }

    /// A season (collection) of the series; returns its id.
    pub async fn add_season(&self, season: i32) -> String {
        self.app
            .create_collection(
                &self.user,
                self.title_id.clone(),
                if season == 0 { "specials" } else { "season" }.into(),
                season.to_string(),
                None,
                None,
                None,
                None,
            )
            .await
            .expect("create season")
            .id
    }

    /// An episode of the series; `season` / `number` may be absent. Returns its id.
    pub async fn add_episode(
        &self,
        collection_id: &str,
        season: Option<i32>,
        number: Option<i32>,
        air_date: Option<&str>,
        monitored: bool,
    ) -> String {
        let id = self
            .app
            .create_episode(
                &self.user,
                self.title_id.clone(),
                Some(collection_id.to_string()),
                "standard".into(),
                number.map(|n| n.to_string()),
                season.map(|n| n.to_string()),
                None,
                Some("Parity episode".to_string()),
                air_date.map(str::to_string),
                None,
                false,
                false,
            )
            .await
            .expect("create episode")
            .id;
        if !monitored {
            self.app
                .services
                .catalog
                .shows
                .set_episodes_monitored(std::slice::from_ref(&id), false)
                .await
                .expect("unmonitor episode");
        }
        id
    }

    /// Writes a media file under the root (path relative to it, the first
    /// component is the title folder) and records it, linked to `episode_ids`
    /// (none for a movie). Returns the file id.
    pub async fn add_file(&self, relative_path: &str, episode_ids: &[String]) -> String {
        self.add_file_for(&self.title_id, relative_path, episode_ids).await
    }

    /// A second (or later) monitored title in the same library; returns its id.
    pub async fn add_title(&self, name: &str) -> String {
        self.app
            .add_title(
                &self.user,
                NewTitle {
                    name: name.to_string(),
                    facet: self.facet.clone(),
                    monitored: true,
                    tags: vec![],
                    external_ids: vec![],
                    ..Default::default()
                },
            )
            .await
            .expect("create title")
            .id
    }

    /// [`Self::add_file`] for another title.
    pub async fn add_file_for(
        &self,
        title_id: &str,
        relative_path: &str,
        episode_ids: &[String],
    ) -> String {
        let path = self.root.join(relative_path);
        std::fs::create_dir_all(path.parent().expect("media path parent"))
            .expect("create media parent");
        std::fs::write(&path, b"video").expect("write media file");
        let folder = self
            .root
            .join(std::path::Path::new(relative_path).components().next().unwrap());
        super::maintenance_title_completion::record_fixture_title_folder(
            &self.app,
            title_id,
            &folder,
        )
        .await;
        let file_id = self
            .app
            .services
            .library
            .media_files
            .insert_media_file(&InsertMediaFileInput {
                title_id: title_id.to_string(),
                file_path: path.to_string_lossy().to_string(),
                size_bytes: 5,
                role: MediaFileRole::Primary,
                ..Default::default()
            })
            .await
            .expect("insert media file");
        for episode_id in episode_ids {
            self.app
                .services
                .library
                .media_files
                .link_file_to_episode(&file_id, episode_id)
                .await
                .expect("link media file to episode");
        }
        file_id
    }

    /// Creates a destructive rule that matches `subject_ids` (every subject of
    /// the kind when empty), evaluates it and arms it, so one
    /// [`Self::handle`] executes the matched candidates.
    pub async fn arm(&self, action: Action, subject_ids: &[String]) {
        self.arm_with_grace(action, subject_ids, 0).await;
    }

    /// [`Self::arm`] with a grace period in days.
    pub async fn arm_with_grace(&self, action: Action, subject_ids: &[String], grace_days: i64) {
        let (subject_kind, kind) = match action {
            Action::DeleteTitle | Action::DeleteTitleExcludingFromLists => (
                MaintenanceRuleSubjectKind::Title,
                MaintenanceActionKind::DeleteTitleAndFiles,
            ),
            Action::UnmonitorAndDeleteFiles => (
                MaintenanceRuleSubjectKind::Episode,
                MaintenanceActionKind::UnmonitorScopeDeleteFiles,
            ),
        };
        let matcher = if subject_ids.is_empty() {
            "package parity\nimport rego.v1\n\nmatch := true\n".to_string()
        } else {
            let set = subject_ids
                .iter()
                .map(|id| format!("{id:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "package parity\nimport rego.v1\n\nmatch if {{\n  input.subject.subject_id in {{{set}}}\n}}\n"
            )
        };
        let created = self
            .app
            .create_maintenance_rule_set(
                &self.user,
                MaintenanceRuleDraft {
                    subject_kind,
                    name: "Parity deletion".into(),
                    description: String::new(),
                    rego_source: matcher,
                    action_definition: MaintenanceActionDefinition::Legacy({
                        let mut spec = MaintenanceActionSpec::new(kind);
                        if matches!(action, Action::DeleteTitleExcludingFromLists) {
                            spec.parameters =
                                crate::maintenance_rules::MaintenanceActionParameters::DeleteTitle {
                                    add_list_exclusion: true,
                                };
                        }
                        spec
                    }),
                    grace_days,
                    storage_root_id: None,
                    library_ids: vec![],
                },
            )
            .await
            .expect("create maintenance rule");
        let rule_id = created.rule_set.id;
        *self.rule_id.lock().unwrap() = Some(rule_id.clone());
        super::maintenance_rules::set_rule_state(
            &self.app,
            &self.user,
            &rule_id,
            MaintenanceRuleState::DryRun,
            None,
        )
        .await;
        super::maintenance_rules::open_maintenance_gates(&self.app, false, true).await;
        self.app
            .run_maintenance_rule_evaluation_job()
            .await
            .expect("evaluate rule");
        let pending = self
            .evaluation
            .all_candidates()
            .await
            .into_iter()
            .filter(|candidate| candidate.rule_set_id == rule_id && !candidate.state.is_terminal())
            .count();
        super::maintenance_rules::arm_rule(
            &self.app,
            &self.user,
            &rule_id,
            MaintenanceEffectArming::Destructive,
            Some(pending as i64),
        )
        .await;
    }

    /// One action-handler pass. Injected failures are cleared afterwards so
    /// the read-backs see the stored state.
    pub async fn handle(&self) -> Handled {
        let result = self.app.run_lifecycle_action_handling_job().await;
        self.titles.fail_get_by_id.store(false, AtomicOrdering::SeqCst);
        *self.titles.fail_reads_of_title_after.lock().await = None;
        if let Some(shows) = &self.shows {
            *shows.fail_title_episodes.lock().await = false;
            shows.fail_episode_monitoring_for.lock().await.clear();
        }
        *self.media_files.list_media_files_for_title_error.lock().await = None;
        #[cfg(unix)]
        for dir in self.locked_dirs.lock().unwrap().drain(..) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
        }
        match result {
            Ok(report) => Handled {
                completed: true,
                reached: report.executed
                    + report.held
                    + report.failed
                    + report.canceled
                    + report.already_satisfied
                    > 0,
                executed: report.executed,
                held: report.held,
                failed: report.failed,
                canceled: report.canceled,
                error: String::new(),
            },
            Err(error) => Handled {
                reached: true,
                error: format!("{error:?}"),
                ..Handled::default()
            },
        }
    }

    /// fork (P59): gives the fixture title an external id, as an arr-tracked
    /// title always has one (a list exclusion is keyed on it).
    pub async fn set_external_id(&self, source: &str, value: &str) {
        let mut store = self.titles.store.lock().await;
        let title = store
            .iter_mut()
            .find(|title| title.id == self.title_id)
            .expect("fixture title");
        title.external_ids = vec![scryer_domain::ExternalId {
            source: source.to_string(),
            kind: None,
            value: value.to_string(),
        }];
    }

    // ── Injected failures (cleared by `handle`) ──────────────────────────

    /// Every title read fails.
    pub fn fail_title_reads(&self) {
        self.titles.fail_get_by_id.store(true, AtomicOrdering::SeqCst);
    }

    /// The title's episodes cannot be read. Series fixtures only.
    pub async fn fail_episode_reads(&self) {
        *self.shows.as_ref().expect("show handle").fail_title_episodes.lock().await = true;
    }

    /// The title's media files cannot be listed.
    pub async fn fail_file_reads(&self) {
        *self.media_files.list_media_files_for_title_error.lock().await =
            Some("media files are unavailable".to_string());
    }

    /// The monitoring write of each episode fails (the stored flag is unchanged).
    pub async fn fail_unmonitor(&self, episode_ids: &[String]) {
        let shows = self.shows.as_ref().expect("show handle");
        shows
            .fail_episode_monitoring_for
            .lock()
            .await
            .extend(episode_ids.iter().cloned());
    }

    /// Removing the file at `relative_path` fails (its folder turns read-only).
    /// Unix only; a no-op elsewhere.
    pub fn lock_file(&self, relative_path: &str) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = self.root.join(relative_path).parent().unwrap().to_path_buf();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))
                .expect("lock folder");
            self.locked_dirs.lock().unwrap().push(dir);
        }
        #[cfg(not(unix))]
        let _ = relative_path;
    }

    /// The armed rule's matcher now cannot decide (its facts are unknown), the
    /// way a degraded fact source leaves a candidate's evaluation failed.
    pub async fn make_rule_unknown(&self) {
        let rule_id = self.rule_id.lock().unwrap().clone().expect("an armed rule");
        let detail = self
            .app
            .get_maintenance_rule_set(&self.user, &rule_id)
            .await
            .expect("read rule")
            .expect("rule exists");
        let mut revision = detail.revision;
        revision.rego_source = scryer_rules::maintenance::rewrite_package_declaration(
            "match := true\n\nunknown := true\n",
            &rule_id,
        );
        self.rules.replace_revision_in_place(revision).await;
    }

    /// The fixture title leaves the catalog behind the rule's back (its files
    /// and candidates stay).
    pub async fn remove_title(&self) {
        self.titles
            .store
            .lock()
            .await
            .retain(|title| title.id != self.title_id);
    }

    /// Reads of this title fail (other titles are unaffected).
    pub async fn fail_reads_of(&self, title_id: &str) {
        *self.titles.fail_reads_of_title_after.lock().await = Some((title_id.to_string(), 0));
    }

    /// Connects an enabled media server that sees the library root as
    /// `server_root`, and records every folder refresh it is asked for.
    /// `refresh_fails` makes each request fail.
    pub fn connect_media_server(&mut self, server_root: &str, refresh_fails: bool) {
        let mut connection = jellyfin_connection(true);
        connection.path_mappings = vec![MediaServerPathMapping {
            source_path: self.root.to_string_lossy().to_string(),
            destination_path: server_root.to_string(),
            sort_order: 0,
        }];
        self.refresh.fail.store(refresh_fails, AtomicOrdering::SeqCst);
        let connections = Arc::new(StubSignalConnections {
            connections: vec![connection],
            ..Default::default()
        });
        let verifier = self.refresh.clone();
        self.app = self.app.clone().with_test_overrides(|services| {
            services
                .with_media_server_connection_store(connections)
                .with_external_identity_verifier(verifier)
        });
    }

    /// Folders handed to the media server, in the server's path namespace.
    pub fn refreshed_folders(&self) -> Vec<String> {
        self.refresh.folders.lock().unwrap().clone()
    }

    /// Action runs that finished `Succeeded`.
    pub async fn succeeded_runs(&self) -> usize {
        self.evaluation
            .all_action_runs()
            .await
            .iter()
            .filter(|run| run.status == LifecycleActionRunStatus::Succeeded)
            .count()
    }

    // ── Read-backs ───────────────────────────────────────────────────────

    pub async fn title_exists(&self) -> bool {
        self.title_exists_of(&self.title_id).await
    }

    pub async fn title_exists_of(&self, title_id: &str) -> bool {
        self.app
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await
            .ok()
            .flatten()
            .is_some()
    }

    pub async fn title_monitored(&self) -> Option<bool> {
        self.app
            .services
            .catalog
            .titles
            .get_by_id(&self.title_id)
            .await
            .ok()
            .flatten()
            .map(|title| title.monitored)
    }

    /// `None` when the episode no longer exists.
    pub async fn episode_monitored(&self, episode_id: &str) -> Option<bool> {
        self.app
            .services
            .catalog
            .shows
            .get_episode_by_id(episode_id)
            .await
            .ok()
            .flatten()
            .map(|episode| episode.monitored)
    }

    /// `None` when the season no longer exists.
    pub async fn season_monitored(&self, collection_id: &str) -> Option<bool> {
        self.app
            .services
            .catalog
            .shows
            .get_collection_by_id(collection_id)
            .await
            .ok()
            .flatten()
            .map(|collection| collection.monitored)
    }

    pub fn file_on_disk(&self, relative_path: &str) -> bool {
        self.root.join(relative_path).exists()
    }

    pub async fn file_row_exists(&self, file_id: &str) -> bool {
        self.app
            .services
            .library
            .media_files
            .get_media_file_by_id(file_id)
            .await
            .ok()
            .flatten()
            .is_some()
    }

    /// Every candidate's end state.
    pub async fn candidates(&self) -> Vec<CandidateEnd> {
        self.evaluation
            .all_candidates()
            .await
            .into_iter()
            .map(|candidate| CandidateEnd {
                subject_id: candidate.subject_id,
                state: format!("{:?}", candidate.state),
                reason: candidate.state_reason,
                grace_seconds: (candidate.due_at - candidate.first_matched_at).num_seconds(),
            })
            .collect()
    }

    /// List exclusions recorded so far.
    pub fn list_exclusions(&self) -> usize {
        self.lists.exclusions.lock().unwrap().len()
    }

    /// True when the download client and submission store were never touched
    /// (spy fixtures only; `true` otherwise).
    pub async fn download_client_untouched(&self) -> bool {
        match &self.spy {
            Some(spy) => spy.is_untouched().await,
            None => true,
        }
    }

    /// The fixture's facet.
    pub fn facet(&self) -> MediaFacet {
        self.facet.clone()
    }
}
