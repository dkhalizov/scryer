//! Parity net, flow area (notes/11-parity-net-design.md § Flow layer, P45).
//!
//! One check per `STK-FLOW-<n>` ID, each one assertion on chain state after a
//! step. The real app runs in-process (`common::TestContext`, temp SQLite);
//! the F2 fakes stand in for Torznab (HTTP), qBittorrent and Plex (ports).
//! Jobs are called directly, never waited on. Media files are tiny stubs or
//! the committed one-second import fixtures. A check that cannot be driven
//! yet fails with `SEAM: <what is missing>`.
// fork (P45)
#![recursion_limit = "256"]

mod common;
mod flow_fakes_support;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::TestContext;
use flow_fakes_support::plex::FakePlexServer;
use flow_fakes_support::qbit::{FakeQbit, FakeQbitProvider};
use flow_fakes_support::subtitles::{FAKE_SUBS, FakeSubs, FakeSubsProvider, offer, offer_in};
use scryer_application::subtitles::wanted::SubtitleLanguagePref;
use scryer_application::{
    JobKey, JobTriggerSource, ProviderPlayedItem, SubtitleDownloadRepository, SubtitleProviderConfigRepository, SubtitleProviderConfigUpdate, UpdateSubtitleSettings,
};
use scryer_domain::SubtitleProviderConfig;
use scryer_infrastructure_configuration::settings::subtitle_provider_config_store::SubtitleProviderConfigStore;
use scryer_application::DownloadClientPluginProvider;
use scryer_infrastructure_acquisition::downloads::{clients::PrioritizedDownloadClientRouter, config_store::DownloadClientConfigStore};
use scryer_application::testing::AppUseCaseTestExt;
use scryer_application::{
    AppUseCase, BlocklistRepository, DownloadClientConfigRepository, DownloadQueuePollerOptions, IndexerConfigRepository,
    DOWNLOAD_CLIENT_ROUTING_SETTINGS_KEY, LibraryRepository, LibraryRootDraft, MediaFileRepository,
    INDEXER_ROUTING_SETTINGS_KEY, IndexerRoutingSettingsEntry, RECYCLE_BIN_ENABLED_KEY, SETTINGS_SCOPE_MEDIA, SaveQualityProfileSettings, SeedingProfileRepository,
    SettingsRepository,
    SubmissionConflictPolicy, import_completed_download, start_download_queue_poller_with_options,
};
use scryer_domain::{ExternalId, IndexerConfig, MediaFacet, NewTitle, Title, User};
use scryer_infrastructure_acquisition::downloads::seeding_profile_store::SeedingProfileStore;
use scryer_infrastructure_acquisition::proxy_config_store::ProxyConfigStore;
use scryer_infrastructure_acquisition::indexers::{artifact_resolver::AcquisitionIndexerArtifactResolver, config_store::IndexerConfigStore};
use scryer_infrastructure_sql::types::SettingDefinitionSeed;
use scryer_mock_apis::torznab::TorznabFake;
use scryer_infrastructure_workflow::workflow::{file_importer::FsFileImporter, stores::ImportStore};
use scryer_parity::Suite;

type Outcome = Result<(), String>;

fn ensure(cond: bool, msg: impl FnOnce() -> String) -> Outcome {
    if cond { Ok(()) } else { Err(msg()) }
}

/// The app wired to the fakes, plus a temp media tree.
struct Flow {
    ctx: TestContext,
    app: AppUseCase,
    user: User,
    qbit: FakeQbit,
    media: tempfile::TempDir,
}

impl Flow {
    async fn new() -> Self {
        Self::with_context(TestContext::new().await).await
    }

    // fork (P74): the body of `new`, over a given context (the direct metadata tests pass their own gateway)
    async fn with_context(ctx: TestContext) -> Self {
        ctx.settings_store
            .batch_ensure_setting_definitions(vec![
                seed("quality.profiles", "json", "[]"),
                seed("quality.profile_id", "string", "\"1080p\""),
                seed(DOWNLOAD_CLIENT_ROUTING_SETTINGS_KEY, "json", "{}"),
                seed(INDEXER_ROUTING_SETTINGS_KEY, "string", "{}"),
                SettingDefinitionSeed {
                    scope: SETTINGS_SCOPE_MEDIA.into(),
                    ..seed(RECYCLE_BIN_ENABLED_KEY, "boolean", "true")
                },
            ])
            .await
            .expect("seed quality settings");
        // our captured config: Radarr's download client files grabs under
        // `radarr`, removes completed and failed downloads, and its media
        // management has the recycle bin off
        for (scope, key, id, value) in [
            (
                "system",
                DOWNLOAD_CLIENT_ROUTING_SETTINGS_KEY,
                Some("movie"),
                r#"{"flow-qbit":{"enabled":true,"category":"radarr","removeCompleted":true,"removeFailed":true,"priority":1}}"#,
            ),
            (SETTINGS_SCOPE_MEDIA, RECYCLE_BIN_ENABLED_KEY, None, "false"),
        ] {
            ctx.settings_store
                .upsert_setting_json(scope, key, id.map(String::from), value.into(), "parity_flow", None)
                .await
                .expect("flow setting");
        }
        let user = ctx.app.find_or_create_default_user().await.expect("user");
        ctx.app
            .save_quality_profile_settings(
                &user,
                SaveQualityProfileSettings {
                    profiles: vec![scryer_application::builtin_default_quality_profile()],
                    replace_existing: true,
                    global_profile_id: Some(
                        scryer_application::BUILTIN_DEFAULT_QUALITY_PROFILE_ID.to_string(),
                    ),
                    category_selections: Vec::new(),
                    global_scoring_persona: None,
                    category_persona_selections: Vec::new(),
                },
            )
            .await
            .expect("quality profile");
        // acquisition idles without an enabled client row; the fake answers for it
        let now = chrono::Utc::now();
        let cfg_store = DownloadClientConfigStore::new(ctx.db.datastore(), ctx.db.encryption_key_state());
        let qrow = scryer_domain::DownloadClientConfig {
            id: "flow-qbit".into(),
            name: "qbit".into(),
            client_type: "qbittorrent".into(),
            config_json: "{}".into(),
            client_priority: 0,
            is_enabled: true,
            status: scryer_domain::DownloadClientStatus::Healthy,
            last_error: None,
            last_seen_at: None,
            proxy_config_id: None,
            created_at: now,
            updated_at: now,
        };
        cfg_store
        .create(qrow.clone())
        .await
        .expect("download client row");
        // the real router and category code run in front of the fake client
        let provider = FakeQbitProvider::default();
        provider.client_for_config(&qrow).expect("fake qbit");
        let qbit = provider.qbit().expect("fake qbit state");
        let datastore = ctx.db.datastore();
        let key = ctx.db.encryption_key_state();
        let indexer_configs = Arc::new(IndexerConfigStore::new(datastore.clone(), key.clone()));
        let proxy_configs = Arc::new(ProxyConfigStore::new(datastore.clone(), key));
        let pipeline = Arc::new(tokio::sync::Semaphore::new(4));
        let resolver = Arc::new(AcquisitionIndexerArtifactResolver::new(
            indexer_configs.clone(),
            proxy_configs.clone(),
            ctx.staged_nzb_store.clone(),
            pipeline.clone(),
        ));
        // wired as main.rs wires the router
        let router = PrioritizedDownloadClientRouter::new(
            Arc::new(cfg_store),
            ctx.settings_store.clone(),
            ctx.staged_nzb_store.clone(),
            pipeline,
            Some(Arc::new(provider.clone())),
        )
        .with_indexer_config_repositories(indexer_configs, proxy_configs)
        .with_indexer_artifact_resolver(resolver)
        .with_seed_goal_resolution(Arc::new(SeedingProfileStore::new(datastore)));
        let client = Arc::new(router);
        let provider = Arc::new(provider);
        let imports = Arc::new(ImportStore::new(ctx.db.datastore()));
        let files = Arc::new(ctx.media_files.clone());
        let scope = Arc::new(ctx.library_state.clone());
        let app = ctx.app.with_test_overrides(move |b| {
            b.with_download_client(client)
                .with_download_client_plugin_provider(provider)
                .with_imports(imports)
                .with_file_importer(Arc::new(FsFileImporter::new()))
                .with_media_files(files)
                .with_acquisition_scope_states(scope)
        });
        Self { ctx, app, user, qbit, media: tempfile::tempdir().expect("media tree") }
    }

    async fn add_torznab(&self, id: &str, fake: &TorznabFake) {
        let now = chrono::Utc::now();
        // our Prowlarr-synced indexers carry seed criteria: ratio 1, 7 days
        let profiles = SeedingProfileStore::new(self.ctx.db.datastore());
        // several indexers share the one profile
        if !profiles.list().await.expect("profiles").iter().any(|p| p.id == "prowlarr-seed") {
            profiles
            .create(scryer_domain::SeedingProfile {
                id: "prowlarr-seed".into(),
                name: "prowlarr-seed".into(),
                ratio: Some(1.0),
                seed_time_minutes: Some(10_080),
                season_pack_mode: scryer_domain::SeasonPackSeedMode::Inherit,
                season_pack_ratio: None,
                season_pack_seed_time_minutes: None,
                honor_tracker_minimums: false,
                goal_met_action: scryer_domain::SeedGoalMetAction::RemoveEntry,
                never_remove: false,
                minimum_seeders: None,
                post_import_tracking: scryer_domain::PostImportTracking::Park,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("seeding profile");
        }
        let url = fake.api_url();
        let config = IndexerConfig {
            last_error_code: None,
            id: id.into(),
            name: id.into(),
            provider_type: "torznab".into(),
            base_url: url.clone(),
            api_key_encrypted: Some("test-api-key".into()),
            is_enabled: true,
            enable_interactive_search: true,
            enable_auto_search: true,
            proxy_config_id: None,
            download_client_id: None,
            seeding_profile_id: Some("prowlarr-seed".into()),
            managed_parent_config_id: None,
            managed_child_key: None,
            managed_metadata_json: None,
            caps_snapshot_json: None,
            rate_limit_seconds: Some(0),
            rate_limit_burst: None,
            max_queries_per_minute: None,
            disabled_until: None,
            last_health_status: None,
            last_error_message: None,
            last_error_at: None,
            config_json: Some(
                serde_json::json!({"base_url": url, "api_key": "test-api-key"}).to_string(),
            ),
            created_at: now,
            updated_at: now,
        };
        IndexerConfigStore::new(self.ctx.db.datastore(), self.ctx.db.encryption_key_state())
            .create(config)
            .await
            .expect("indexer config");
    }

    async fn set_root(&self, facet: MediaFacet) -> String {
        let library_id = scryer_domain::default_library_id_for_facet(&facet);
        let library = self.ctx.libraries.get_by_id(&library_id).await.unwrap().unwrap();
        let path = self.media.path().display().to_string();
        // a second movie keeps the root it already has
        if let Some(root) = library.roots.iter().find(|r| r.path == path) {
            return root.id.clone();
        }
        let updated = self
            .ctx
            .libraries
            .update(
                &library_id,
                library.name,
                library.slug,
                vec![LibraryRootDraft {
                    id: None,
                    path,
                    is_default: true,
                }],
            )
            .await
            .expect("root");
        updated.roots.iter().find(|r| r.is_default).expect("root").id.clone()
    }

    async fn add_movie(&self, name: &str, tmdb: &str) -> Title {
        let root = self.set_root(MediaFacet::Movie).await;
        let title = self
            .app
            .add_title(
                &self.user,
                NewTitle {
                    name: name.into(),
                    facet: MediaFacet::Movie,
                    monitored: true,
                    external_ids: vec![ExternalId::new("tmdb", tmdb)],
                    root_folder_id: Some(root),
                    year: Some(2024),
                    min_availability: Some("announced".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("add movie");
        title
    }

    /// The 20 s stubs must pass the runtime-sample check. Set after the grab:
    /// a one-minute runtime would make the 8 GB feed items fail the size limit.
    async fn shorten(&self, title: &Title) {
        let done = sqlx::query("UPDATE titles SET runtime_minutes = 1 WHERE id = ?")
            .bind(&title.id)
            .execute(&self.ctx.db.pool)
            .await
            .expect("short runtime");
        assert_eq!(done.rows_affected(), 1);
    }

    /// Queue the title's wanted search, then run one acquisition cycle.
    async fn search_and_grab(&self, title: &Title) {
        let outcome = self
            .app
            .trigger_title_wanted_search(&self.user, &title.id, SubmissionConflictPolicy::Skip)
            .await
            .expect("queue search");
        assert_eq!(outcome.queued_count, 1, "wanted search queued nothing: {outcome:?}");
        self.app.run_acquisition_cycle_for_test().await;
    }
}

fn seed(key: &str, ty: &str, default: &str) -> SettingDefinitionSeed {
    SettingDefinitionSeed {
        category: "media".into(),
        scope: "system".into(),
        key_name: key.into(),
        data_type: ty.into(),
        default_value_json: default.into(),
        is_sensitive: false,
        validation_json: None,
    }
}

// --- checks ---------------------------------------------------------------

fn fixture(res: u32, dest: &Path) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        // 20 s of black at 1 fps: the import gate rejects anything under 15 s
        .join("../../tests/fixtures/flow/media")
        .join(format!("h264_{res}p_20s.mkv"));
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::copy(src, dest).expect("copy import fixture");
}

/// Movie chain: add -> search -> grab. Shared by 0004..0006, 0010, 0011, 0016.
struct Grabbed {
    flow: Flow,
    fake: TorznabFake,
    title: Title,
}

async fn grabbed_movie() -> Grabbed {
    let flow = Flow::new().await;
    let fake = TorznabFake::start().await;
    // caps carry no movie search, so Scryer asks `t=search`: serve the movie feed there
    let movie = include_str!("../../../tests/fixtures/flow/torznab/movie.xml");
    fake.set_feed("search", movie);
    fake.set_feed("movie", movie);
    flow.add_torznab("idx-a", &fake).await;
    let title = flow.add_movie("Invented Movie", "9001").await;
    flow.search_and_grab(&title).await;
    Grabbed { flow, fake, title }
}

impl Grabbed {
    fn hash(&self) -> Result<String, String> {
        self.flow
            .qbit
            .adds()
            .first()
            .map(|a| a.hash.clone())
            .ok_or_else(|| "no grab reached the client".to_string())
    }

    /// Put a finished payload in a temp downloads tree and mark it complete.
    async fn complete(&self, hash: &str) -> PathBuf {
        self.flow.shorten(&self.title).await;
        let dir = self.flow.media.path().join("downloads").join("payload");
        fixture(1080, &dir.join("Invented.Movie.2024.1080p.BluRay.x264-FAKEGRP.mkv"));
        self.flow.qbit.complete(hash, dir.to_str().unwrap());
        dir
    }

    /// A tracked-download poller on a short tick (the loop is the app's own;
    /// ponytail: real interval timer, there is no single-tick entry point).
    fn poller(&self) -> (tokio_util::sync::CancellationToken, tokio::task::JoinHandle<()>) {
        let token = tokio_util::sync::CancellationToken::new();
        let (_tx, rx) = tokio::sync::mpsc::channel(8);
        let (_stx, srx) = tokio::sync::mpsc::channel(1);
        let options = DownloadQueuePollerOptions {
            interval: std::time::Duration::from_millis(50),
            ..Default::default()
        };
        let handle = tokio::spawn(start_download_queue_poller_with_options(
            self.flow.app.clone(),
            token.clone(),
            rx,
            srx,
            options,
        ));
        (token, handle)
    }

    async fn imported_paths(&self) -> Vec<String> {
        self.flow
            .ctx
            .media_files
            .list_media_files_for_title(&self.title.id)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.file_path)
            .collect()
    }

}

/// Seerr's per-server defaults (default profile, one root, series tag, season folders off,
/// movie min availability Released) live on a list route in Scryer; the check pins that mapping.
async fn c0003() -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    use scryer_application::BUILTIN_DEFAULT_QUALITY_PROFILE_ID;
    use scryer_application::TitleRepository;
    let mut bad: Vec<String> = Vec::new();
    for series in [true, false] {
        let (facet, monitor, kind, ids, route) = if series {
            (
                MediaFacet::Series,
                "allepisodes",
                scryer_plugin_sdk::ListMediaKind::Series,
                false,
                RouteOverrides { tags: vec!["4k".into()], use_season_folders: Some(false), min_availability: None },
            )
        } else {
            (
                MediaFacet::Movie,
                "monitored",
                scryer_plugin_sdk::ListMediaKind::Movie,
                true,
                RouteOverrides { min_availability: Some("released".into()), ..Default::default() },
            )
        };
        let label = if series { "series" } else { "movie" };
        let item = watchlist_item("req-1", "Invented Title", 2024, kind, &[("tmdb", "9103")]);
        let (flow, root_id, requests) = watchlist_sync(facet, monitor, item, ids, route).await?;
        let Some(id) = requests.first().and_then(|r| r.created_title_id.clone()) else {
            bad.push(format!("{label}: approved request created no title: {requests:?}"));
            continue;
        };
        let title = flow.ctx.titles.get_by_id(&id).await.map_err(|e| e.to_string())?.ok_or("title gone")?;
        let has = |t: &str| title.tags.iter().any(|x| x == t);
        let mut check = |ok: bool, what: &str| {
            if !ok {
                bad.push(format!("{label}: {what}; tags {:?}, root {:?}, min_availability {:?}", title.tags, title.root_folder_id, title.min_availability));
            }
        };
        check(title.root_folder_id == root_id, "not on the single root folder");
        check(title.monitored, "not monitored");
        check(
            has(&format!("scryer:quality-profile:{BUILTIN_DEFAULT_QUALITY_PROFILE_ID}")),
            "not on the default quality profile",
        );
        check(
            requests[0].approved_quality_profile_id.as_deref() == Some(BUILTIN_DEFAULT_QUALITY_PROFILE_ID),
            "request did not keep the default profile",
        );
        if series {
            check(has("4k"), "missing the series tag");
            check(has("scryer:season-folder:disabled") && !has("scryer:season-folder:enabled"), "season folders not off");
        } else {
            check(!title.tags.iter().any(|t| !t.starts_with("scryer:")), "movie carries a user tag");
            check(title.min_availability.as_deref() == Some("released"), "min availability not Released");
        }
    }
    ensure(bad.is_empty(), || bad.join(" | "))
}

async fn c0004() -> Outcome {
    let flow = Flow::new().await;
    let movie = include_str!("../../../tests/fixtures/flow/torznab/movie.xml");
    let (a, b, c) = (TorznabFake::start().await, TorznabFake::start().await, TorznabFake::start().await);
    for fake in [&a, &b, &c] {
        fake.set_feed("search", movie);
        fake.set_feed("movie", movie);
    }
    flow.add_torznab("idx-a", &a).await;
    flow.add_torznab("idx-b", &b).await;
    flow.add_torznab("idx-c", &c).await;
    // Prowlarr's sync: enabled indexers only, lower number = higher priority.
    // idx-b is added second, so insertion order cannot satisfy the check.
    let entry = |id: &str, enabled: bool, priority: i32| IndexerRoutingSettingsEntry {
        indexer_id: id.into(),
        enabled,
        categories: vec!["2000".into()],
        priority,
    };
    flow.app
        .update_indexer_routing(
            &flow.user,
            "movie",
            vec![entry("idx-a", true, 25), entry("idx-b", true, 1), entry("idx-c", false, 1)],
        )
        .await
        .expect("routing");
    let title = flow.add_movie("Invented Movie", "9001").await;
    flow.search_and_grab(&title).await;
    ensure(!a.search_queries().is_empty() && !b.search_queries().is_empty(), || {
        format!("an enabled indexer was not searched; a: {:?} b: {:?}", a.queries(), b.queries())
    })?;
    ensure(c.queries().is_empty(), || format!("the disabled indexer was queried: {:?}", c.queries()))?;
    let adds = flow.qbit.adds();
    ensure(adds.len() == 1, || format!("expected one grab, got {}", adds.len()))?;
    ensure(adds[0].indexer_name.as_deref().is_some_and(|n| n.starts_with("idx-b")), || {
        format!("equal releases: grabbed from {:?}, not the priority-1 idx-b", adds[0].indexer_name)
    })
}

async fn c0005() -> Outcome {
    let g = grabbed_movie().await;
    let adds = g.flow.qbit.adds();
    ensure(adds.len() == 1, || format!("expected one grab, got {}", adds.len()))?;
    let title = adds[0].release_title.clone().unwrap_or_default();
    // Our captured profile and custom formats are private; the built-in
    // profile must pick the 1080p BluRay over the 2160p WEB-DL DV feed item.
    ensure(title.contains("1080p"), || format!("grabbed {title:?}"))
}

async fn c0006() -> Outcome {
    let g = grabbed_movie().await;
    let adds = g.flow.qbit.adds();
    let add = adds.first().ok_or("no grab reached the client")?;
    ensure(add.category.as_deref() == Some("radarr"), || {
        format!("category {:?}, want radarr", add.category)
    })
}

/// Direct movie import of one 1080p fixture; returns the import result.
async fn import_movie(
    flow: &Flow,
    title: &Title,
    release: &str,
    item: &str,
    res: u32,
) -> scryer_domain::ImportResult {
    let dir = flow.media.path().join("downloads").join(item);
    fixture(res, &dir.join(format!("{release}.mkv")));
    let completed = scryer_domain::CompletedDownload {
        subtitle_paths: Vec::new(),
        client_type: "qbittorrent".into(),
        client_id: "flow-qbit".into(),
        download_client_item_id: item.into(),
        download_id: None,
        name: release.into(),
        release_name: Some(release.into()),
        dest_dir: dir.display().to_string(),
        category: Some("radarr".into()),
        size_bytes: None,
        completed_at: None,
        parameters: vec![
            ("*scryer_title_id".into(), title.id.clone()),
            ("*scryer_facet".into(), "movie".into()),
        ],
        posted_file_names: Vec::new(),
    };
    import_completed_download(&flow.app, &flow.user, &completed)
        .await
        .expect("import")
}

async fn c0007() -> Outcome {
    let flow = Flow::new().await;
    let title = flow.add_movie("Invented Movie: Reckoning", "9002").await;
    flow.shorten(&title).await;
    let r = import_movie(&flow, &title, "Invented.Movie.Reckoning.2024.1080p.BluRay.x264-FAKEGRP", "i7", 1080).await;
    let dest = r.dest_path.clone().ok_or_else(|| format!("not imported: {:?} {:?}", r.decision, r.error_message))?;
    let name = Path::new(&dest).file_name().unwrap().to_string_lossy().to_string();
    ensure(r.link_type == Some(scryer_domain::ImportStrategy::HardLink), || {
        format!("link type {:?}, want hardlink", r.link_type)
    })?;
    ensure(!name.contains(':') && name.contains("Invented Movie - Reckoning"), || {
        format!("file name {name:?}: colon not replaced by ' - ' (Smart colons)")
    })
}

async fn c0008() -> Outcome {
    let flow = Flow::new().await;
    let title = flow.add_movie("Invented Movie", "9003").await;
    flow.shorten(&title).await;
    let r = import_movie(&flow, &title, "Invented.Movie.2024.1080p.BluRay.x264-FAKEGRP", "i8", 1080).await;
    let dest = r.dest_path.ok_or("not imported")?;
    ensure(Path::new(&dest).starts_with(flow.media.path()) && Path::new(&dest).is_file(), || {
        format!("{dest} is not a file under the root folder {}", flow.media.path().display())
    })
}

/// The flow app plus the fake subtitle provider, with our Bazarr languages:
/// English, not hearing-impaired, not forced. On-import search is off (it
/// sleeps before searching); the SubtitleSearch job is called directly.
async fn with_subtitles(flow: &Flow) -> Result<(AppUseCase, FakeSubs), String> {
    // as settings_bootstrap.rs defines them
    let defs = [
        ("subtitles.enabled", "boolean", "false"),
        ("subtitles.languages", "json", "[]"),
        ("subtitles.auto_download_on_import", "boolean", "false"),
        ("subtitles.minimum_score_series", "number", "90"),
        ("subtitles.minimum_score_movie", "number", "70"),
        ("subtitles.search_interval_hours", "number", "6"),
        ("subtitles.include_ai_translated", "boolean", "false"),
        ("subtitles.include_machine_translated", "boolean", "false"),
        ("subtitles.sync_enabled", "boolean", "false"),
        ("subtitles.sync_threshold_series", "number", "90"),
        ("subtitles.sync_threshold_movie", "number", "70"),
        ("subtitles.sync_max_offset_seconds", "number", "60"),
    ];
    flow.ctx
        .settings_store
        .batch_ensure_setting_definitions(
            defs.iter().map(|(k, t, d)| SettingDefinitionSeed { category: "subtitles".into(), ..seed(k, t, d) }).collect(),
        )
        .await
        .map_err(|e| e.to_string())?;
    let now = chrono::Utc::now();
    let configs = Arc::new(SubtitleProviderConfigStore::new(flow.ctx.db.datastore(), flow.ctx.db.encryption_key_state()));
    configs
        .create(SubtitleProviderConfig {
            id: "flow-subs".into(),
            name: FAKE_SUBS.into(),
            provider_type: FAKE_SUBS.into(),
            config_json: "{}".into(),
            enabled_facets: vec!["movie".into(), "series".into()],
            is_enabled: true,
            last_health_status: None,
            last_error: None,
            last_error_at: None,
            disabled_until: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .map_err(|e| e.to_string())?;
    let subs = FakeSubs::default();
    let provider = Arc::new(FakeSubsProvider(subs.clone()));
    let app = flow
        .app
        .with_test_overrides(|b| b.with_subtitle_provider_configs(configs).with_subtitle_plugin_provider(provider));
    app.update_subtitle_settings(
        &flow.user,
        UpdateSubtitleSettings {
            enabled: true,
            languages: vec![SubtitleLanguagePref { code: "eng".into(), hearing_impaired: false, forced: false }],
            auto_download_on_import: false,
            minimum_score_series: 90,
            minimum_score_movie: 70,
            search_interval_hours: 6,
            include_ai_translated: false,
            include_machine_translated: false,
            sync_enabled: false,
            sync_threshold_series: 90,
            sync_threshold_movie: 70,
            sync_max_offset_seconds: 60,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok((app, subs))
}

async fn c0009() -> Outcome {
    let flow = Flow::new().await;
    let title = flow.add_movie("Invented Movie", "9009").await;
    flow.shorten(&title).await;
    let r = import_movie(&flow, &title, "Invented.Movie.2024.1080p.BluRay.x264-FAKEGRP", "i9", 1080).await;
    r.dest_path.ok_or_else(|| format!("not imported: {:?} {:?}", r.decision, r.error_message))?;
    let (app, subs) = with_subtitles(&flow).await?;
    let store = &flow.ctx.library_state;
    let rows = || async { SubtitleDownloadRepository::list_for_title(store, &title.id).await.map_err(|e| e.to_string()) };
    let cycle = || async {
        app.run_scheduled_job_now(JobKey::SubtitleSearch, JobTriggerSource::ScheduledInterval)
            .await
            .map_err(|e| format!("subtitle job: {e}"))
    };
    let one_row = |rows: &[scryer_domain::SubtitleDownload], step: &str| -> Result<scryer_domain::SubtitleDownload, String> {
        match rows {
            [row] => Ok(row.clone()),
            _ => Err(format!("{step}: expected one subtitle row, got {rows:?}")),
        }
    };

    // After import: one search for English, not HI. The HI offer ties and
    // the forced one scores higher; neither may win a plain English want.
    subs.set_offers(vec![offer("f-low", 100, false, false), offer("f-hi", 100, true, false), offer("f-forced", 119, false, true)]);
    cycle().await?;
    let queries = subs.queries();
    ensure(queries.len() == 1, || format!("first cycle: expected one provider search, got {}", queries.len()))?;
    ensure(queries[0].languages == ["eng"] && queries[0].hearing_impaired == Some(false), || {
        format!("query asked for {:?} hi={:?}, want [eng] hi=false", queries[0].languages, queries[0].hearing_impaired)
    })?;
    let first = one_row(&rows().await?, "first cycle")?;
    ensure(
        first.provider_file_id.as_deref() == Some("f-low")
            && first.language == "eng"
            && !first.hearing_impaired
            && !first.forced
            && first.score == Some(100),
        || format!("first cycle chose {first:?}, want f-low eng plain score 100"),
    )?;
    ensure(Path::new(&first.file_path).is_file(), || format!("subtitle file {} missing", first.file_path))?;

    // Outside the 7-day window a low score is left alone.
    let old = scryer_domain::SubtitleDownload {
        downloaded_at: (chrono::Utc::now() - chrono::Duration::days(8)).to_rfc3339(),
        ..first.clone()
    };
    SubtitleDownloadRepository::insert(store, &old).await.map_err(|e| e.to_string())?;
    subs.set_offers(vec![offer("f-high", 118, false, false)]);
    cycle().await?;
    ensure(subs.queries().len() == 1, || "an 8-day-old subtitle was searched for an upgrade".into())?;
    let kept = one_row(&rows().await?, "outside window")?;
    ensure(kept.score == Some(100), || format!("outside window: row changed to {kept:?}"))?;

    // Inside the window: upgraded to the better plain one; the higher HI and
    // forced offers are a different kind and do not replace it.
    SubtitleDownloadRepository::insert(store, &first).await.map_err(|e| e.to_string())?;
    subs.set_offers(vec![offer("f-high", 118, false, false), offer("f-hi2", 119, true, false), offer("f-forced2", 120, false, true)]);
    cycle().await?;
    ensure(subs.queries().len() == 2, || format!("upgrade: expected a second search, got {}", subs.queries().len()))?;
    let up = one_row(&rows().await?, "upgrade")?;
    ensure(
        up.provider_file_id.as_deref() == Some("f-high") && up.score == Some(118) && !up.hearing_impaired && !up.forced,
        || format!("upgrade chose {up:?}, want f-high plain score 118"),
    )?;
    ensure(Path::new(&up.file_path).is_file(), || format!("upgraded subtitle file {} missing", up.file_path))?;

    // At the cutoff (raw 117 for a movie) there is nothing more to search.
    subs.set_offers(vec![offer("f-top", 120, false, false)]);
    cycle().await?;
    ensure(subs.queries().len() == 2, || "a subtitle at the cutoff was searched again".into())?;
    let last = one_row(&rows().await?, "at cutoff")?;
    ensure(last.score == Some(118), || format!("at cutoff: row changed to {last:?}"))
}

async fn c0010() -> Outcome {
    let g = grabbed_movie().await;
    let hash = g.hash()?;
    g.complete(&hash).await;
    g.flow.qbit.set_seeding(&hash, 99.0, 999_999);
    let (token, handle) = g.poller();
    let imported = loop_until(|| async { !g.imported_paths().await.is_empty() }).await;
    let gone = loop_until(|| async { g.flow.qbit.torrents().is_empty() }).await;
    token.cancel();
    let _ = handle.await;
    ensure(imported, || "the completed download was not imported".into())?;
    ensure(gone, || "the torrent was not removed after its seed goal".into())?;
    let paths = g.imported_paths().await;
    ensure(paths.iter().all(|p| Path::new(p).is_file()), || {
        format!("imported file missing after torrent removal: {paths:?}")
    })
}

async fn loop_until<F: Fn() -> Fut, Fut: Future<Output = bool>>(f: F) -> bool {
    for _ in 0..200 {
        if f().await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

async fn c0011() -> Outcome {
    let g = grabbed_movie().await;
    let hash = g.hash()?;
    g.flow.qbit.fail(&hash);
    let before = g.fake.search_queries().len();
    let (token, handle) = g.poller();
    // D96: like the arrs, the torrent itself goes only once the client says it
    // can be removed (qBittorrent: seed limit reached), so it is not asserted.
    let blocklisted = loop_until(|| async {
        !g.flow.ctx.library_state.blocklist.list_for_title(&g.title.id, 10).await.unwrap_or_default().is_empty()
    })
    .await;
    g.flow.app.run_acquisition_cycle_for_test().await;
    token.cancel();
    let _ = handle.await;
    ensure(blocklisted, || "the failed release was not blocklisted".into())?;
    ensure(g.fake.search_queries().len() > before, || "no new search ran after the failure".into())
}

async fn c0012() -> Outcome {
    let flow = Flow::new().await;
    let title = flow.add_movie("Invented Movie", "9004").await;
    flow.shorten(&title).await;
    let first = import_movie(&flow, &title, "Invented.Movie.2024.720p.BluRay.x264-FAKEGRP", "u1", 720).await;
    let old = first.dest_path.ok_or("first import failed")?;
    let second = import_movie(&flow, &title, "Invented.Movie.2024.1080p.BluRay.x264-FAKEGRP", "u2", 1080).await;
    let new = second.dest_path.clone().ok_or_else(|| format!("upgrade not imported: {:?} {:?}", second.decision, second.error_message))?;
    ensure(Path::new(&new).is_file(), || format!("new file {new} missing"))?;
    ensure(new == old || !Path::new(&old).exists(), || format!("old file {old} still on disk (no recycle bin wanted)"))?;
    let recycled = walk(flow.media.path()).into_iter().any(|p| p.to_string_lossy().to_lowercase().contains("recycle"));
    ensure(!recycled, || "the old file went to a recycle bin".into())
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            out.push(e.path());
            if e.path().is_dir() {
                out.extend(walk(&e.path()));
            }
        }
    }
    out
}

/// "Made Up Show" (tvdb 4242) with season 1 episodes airing `offsets` days from today, seeded
/// by SQL in the series root. Returns the title id.
async fn seed_show(flow: &Flow, offsets: &[i64]) -> Result<&'static str, String> {
    let title_id = "flow-series-1";
    let pool = &flow.ctx.db.pool;
    let (library, root): (String, String) = sqlx::query_as(
        "SELECT l.id, r.id FROM libraries l JOIN library_roots r ON r.library_id = l.id \
         WHERE l.facet = 'series' AND r.is_default = 1 LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| format!("series library: {e}"))?;
    let created = chrono::Utc::now().to_rfc3339();
    let q = |sql: &'static str| sqlx::query(sql);
    q("INSERT INTO titles (id, name, name_normalized, facet, monitored, created_at, slug, year, first_aired, \
       runtime_minutes, external_ids, library_id, root_folder_id) VALUES (?, 'Made Up Show', 'made up show', 'series', 1, ?, 'made-up-show', 2026, '2026-01-01', 45, ?, ?, ?)")
        .bind(title_id).bind(&created).bind(serde_json::to_string(&[ExternalId::new("tvdb", "4242")]).unwrap()).bind(&library).bind(&root)
        .execute(pool).await.map_err(|e| format!("seed title: {e}"))?;
    // our series carry a tvdb id, so Scryer searches by id (the free-text "Title S01" query is
    // title-guarded and refuses a real release name)
    q("INSERT INTO title_external_ids (id, title_id, library_id, facet, source, external_kind, external_id, external_key, \
       created_at, updated_at) VALUES ('flow-series-1-tvdb', ?, ?, 'series', 'tvdb', 'series', '4242', 'tvdb:series:4242', ?, ?)")
        .bind(title_id).bind(&library).bind(&created).bind(&created)
        .execute(pool).await.map_err(|e| format!("seed tvdb id: {e}"))?;
    q("INSERT INTO collections (id, title_id, collection_type, collection_index, created_at, monitored) \
       VALUES ('flow-season-1', ?, 'season', '1', ?, 1)")
        .bind(title_id).bind(&created)
        .execute(pool).await.map_err(|e| format!("seed season: {e}"))?;
    for (i, off) in offsets.iter().enumerate() {
        let n = i + 1;
        let air = (chrono::Utc::now() + chrono::Duration::days(*off)).format("%Y-%m-%d").to_string();
        q("INSERT INTO episodes (id, title_id, collection_id, episode_type, episode_number, season_number, title, air_date, \
           created_at, monitored) VALUES (?, ?, 'flow-season-1', 'standard', ?, '1', ?, ?, ?, 1)")
            .bind(format!("flow-s01e{n:02}")).bind(title_id).bind(n.to_string()).bind(format!("Invented Episode {n}"))
            .bind(air).bind(&created)
            .execute(pool).await.map_err(|e| format!("seed episode: {e}"))?;
    }
    Ok(title_id)
}

/// Seed a 3-episode season 1 by SQL (as the acquisition bench does) and run the wanted search
/// plus one acquisition cycle against a feed holding a season pack and the three episodes.
/// `offsets` are air dates in days from now. Returns the grabbed release titles and the
/// season-scoped tvsearch queries (no `ep`).
async fn grab_season(offsets: [i64; 3]) -> Result<(Vec<String>, usize), String> {
    let flow = Flow::new().await;
    flow.set_root(MediaFacet::Series).await;
    flow.ctx
        .settings_store
        .upsert_setting_json(
            "system",
            DOWNLOAD_CLIENT_ROUTING_SETTINGS_KEY,
            Some("series".into()),
            r#"{"flow-qbit":{"enabled":true,"category":"sonarr","removeCompleted":true,"removeFailed":true,"priority":1}}"#.into(),
            "parity_flow",
            None,
        )
        .await
        .expect("series routing");
    let fake = TorznabFake::start().await;
    let feed = include_str!("../../../tests/fixtures/flow/torznab/season.xml");
    fake.set_feed("search", feed);
    fake.set_feed("tvsearch", feed);
    flow.add_torznab("idx-a", &fake).await;
    let title_id = seed_show(&flow, &offsets).await?;

    let queued = flow
        .app
        .trigger_title_wanted_search(&flow.user, title_id, SubmissionConflictPolicy::Skip)
        .await
        .map_err(|e| format!("queue search: {e}"))?;
    if queued.queued_count == 0 {
        return Err(format!("wanted search queued nothing: {queued:?}"));
    }
    flow.app.run_acquisition_cycle_for_test().await;
    let adds = flow.qbit.adds().into_iter().map(|a| a.release_title.unwrap_or_default()).collect();
    let season_queries = fake.search_queries().iter().filter(|q| q.param("season") == Some("1") && q.param("ep").is_none()).count();
    Ok((adds, season_queries))
}

/// Sonarr: a fully aired season is grabbed as one pack (a season-scoped search), a season with an
/// unaired episode only per episode (FullSeasonSpecification).
async fn c0013() -> Outcome {
    let mut bad: Vec<String> = Vec::new();
    let is_pack = |t: &str| t.contains(".S01.") && !t.contains("S01E");
    match grab_season([-30, -23, -16]).await {
        Err(e) => bad.push(format!("aired season: {e}")),
        Ok((adds, season_queries)) => {
            if !(adds.len() == 1 && is_pack(&adds[0])) {
                bad.push(format!("aired season not grabbed as one pack: {adds:?}"));
            }
            if season_queries == 0 {
                bad.push("aired season: no season-scoped tvsearch (season=1, no ep)".into());
            }
        }
    }
    match grab_season([-14, -7, 14]).await {
        Err(e) => bad.push(format!("airing season: {e}")),
        Ok((adds, _)) => {
            let mut eps: Vec<&str> = adds.iter().map(String::as_str).collect();
            eps.sort();
            let ok = eps.len() == 2 && eps[0].contains("S01E01") && eps[1].contains("S01E02");
            if !ok {
                bad.push(format!("airing season should grab E01 and E02 only, got {adds:?}"));
            }
        }
    }
    ensure(bad.is_empty(), || bad.join("; "))
}

// --- cleanup (our Maintainerr rules, run as Scryer maintenance rules) -------

const PLEX_CONN: &str = "flow-plex";

/// Rego: `stamp` (an RFC 3339 fact) lies more than `days` days before the evaluation time.
/// Age is measured on the evaluation clock, so the checks backdate rows instead of moving it.
fn older_than(stamp: &str, days: i64) -> String {
    format!(
        "time.parse_rfc3339_ns(input.evaluation_time) - time.parse_rfc3339_ns(input.facts.{stamp}) > {days} * 86400000000000"
    )
}

/// Maintenance switched on with actions unpaused, and a Plex server whose watched state the real
/// sweep reads from `plex`. `viewers` are `(Scryer user id, Plex account id)` links.
async fn cleanup_app(flow: &Flow, plex: &FakePlexServer, viewers: &[(&str, &str)]) -> Result<AppUseCase, String> {
    use scryer_application::{MediaServerConnectionRepository, UserExternalAccountRepository};
    use scryer_domain::{
        AppPermissionMask, ExternalAccountProvider, ExternalAccountStatus, MediaServerConnection, MediaServerProvider,
        UserExternalAccount,
    };
    use scryer_infrastructure_library::media::servers::MediaServerConnectionStore;
    // the four gates are registered at bootstrap, which the harness skips
    let gates = ["evaluation", "result_display", "reversible_effects", "destructive_effects"]
        .map(|g| seed(&format!("maintenance.gate.{g}"), "boolean", "false"));
    flow.ctx.settings_store.batch_ensure_setting_definitions(gates.into()).await.map_err(|e| format!("gate settings: {e}"))?;
    let now = chrono::Utc::now();
    MediaServerConnectionStore::new(flow.ctx.db.datastore(), flow.ctx.db.encryption_key_state())
        .create(MediaServerConnection {
            id: PLEX_CONN.into(),
            provider: MediaServerProvider::Plex,
            display_name: "Plex".into(),
            base_url: "http://plex.invalid".into(),
            external_url: None,
            enabled: true,
            login_enabled: false,
            linking_enabled: true,
            auto_add_enabled: false,
            default_app_permissions: AppPermissionMask::default(),
            default_library_grants: Vec::new(),
            machine_id: None,
            api_key: Some("plex-token".into()),
            emby_server_id: None,
            emby_connect_enabled: false,
            path_mappings: Vec::new(),
            created_at: now,
            updated_at: now,
        })
        .await
        .map_err(|e| format!("plex connection: {e}"))?;
    for (user_id, account) in viewers {
        UserExternalAccountRepository::create(
            &flow.ctx.users,
            UserExternalAccount {
                id: format!("link-{account}"),
                user_id: (*user_id).into(),
                provider: ExternalAccountProvider::Plex,
                connection_id: PLEX_CONN.into(),
                external_user_id: Some((*account).into()),
                username: (*account).into(),
                display_name: None,
                avatar_url: None,
                status: ExternalAccountStatus::Active,
                verified_at: Some(now),
                last_login_at: None,
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .map_err(|e| format!("plex link: {e}"))?;
    }
    let source = Arc::new(plex.clone());
    let app = flow.app.with_test_overrides(move |b| b.with_media_server_signal_source(source));
    app.set_maintenance_instance_gates(
        &flow.user,
        scryer_application::maintenance_rules::MaintenanceGatesUpdate { enabled: Some(true), actions_paused: Some(false) },
    )
    .await
    .map_err(|e| format!("maintenance gates: {e}"))?;
    Ok(app)
}

/// Plex's library mapping: which server item is which Scryer movie or episode. The watch re-check
/// before a delete reads the item through it.
async fn map_plex_items(flow: &Flow, items: &[(scryer_domain::MediaServerPlaybackEntityKind, &str, &str)]) -> Result<(), String> {
    use scryer_application::MediaServerConnectionRepository;
    let now = chrono::Utc::now();
    scryer_infrastructure_library::media::servers::MediaServerConnectionStore::new(flow.ctx.db.datastore(), flow.ctx.db.encryption_key_state())
        .replace_playback_items_for_connection(
            PLEX_CONN,
            items
                .iter()
                .map(|(kind, entity, item)| scryer_domain::MediaServerPlaybackItem {
                    connection_id: PLEX_CONN.into(),
                    entity_kind: *kind,
                    entity_id: (*entity).into(),
                    provider_item_id: (*item).into(),
                    last_seen_at: now,
                })
                .collect(),
        )
        .await
        .map_err(|e| format!("plex mapping: {e}"))
}

/// A played Plex movie (by tmdb id) or episode (by series tvdb id, S01E`ep`), last played `days` ago.
fn played(item: &str, tmdb: Option<&str>, tvdb_ep: Option<(&str, i64)>, days: i64) -> ProviderPlayedItem {
    use std::collections::BTreeMap;
    let kind = if tvdb_ep.is_some() { scryer_domain::MediaServerSignalKind::Episode } else { scryer_domain::MediaServerSignalKind::Movie };
    ProviderPlayedItem {
        provider_item_id: item.into(),
        kind,
        name: None,
        external_ids: tmdb.map(|t| BTreeMap::from([("tmdb".to_string(), t.to_string())])).unwrap_or_default(),
        series_external_ids: tvdb_ep.map(|(t, _)| BTreeMap::from([("tvdb".to_string(), t.to_string())])).unwrap_or_default(),
        series_provider_item_id: tvdb_ep.map(|_| "plex-show".to_string()),
        season_number: tvdb_ep.map(|_| 1),
        episode_number: tvdb_ep.map(|(_, e)| e),
        played: true,
        play_count: 1,
        // whole seconds, as the store keeps them, so the live re-check reads the same play
        last_played_at: Some(chrono::DateTime::from_timestamp((chrono::Utc::now() - chrono::Duration::days(days)).timestamp(), 0).unwrap()),
        is_favorite: false,
        file_paths: Vec::new(),
    }
}

/// An armed rule with no grace period. Deleting rules need the reviewed revision and the current
/// candidate count (none yet).
async fn cleanup_rule(
    app: &AppUseCase,
    user: &User,
    subject_kind: scryer_domain::MaintenanceRuleSubjectKind,
    name: &str,
    rego: &str,
    action: scryer_application::maintenance_rules::MaintenanceActionKind,
) -> Result<String, String> {
    use scryer_application::maintenance_rules::{MaintenanceActionDefinition, MaintenanceActionSpec, MaintenanceRuleDraft};
    let detail = app
        .create_maintenance_rule_set(
            user,
            MaintenanceRuleDraft {
                subject_kind,
                name: name.into(),
                description: String::new(),
                rego_source: rego.into(),
                action_definition: MaintenanceActionDefinition::Legacy(MaintenanceActionSpec::new(action)),
                grace_days: 0,
                storage_root_id: None,
                library_ids: Vec::new(),
            },
        )
        .await
        .map_err(|e| format!("rule {name}: {e}"))?;
    let confirm = scryer_domain::MaintenanceRuleArmingConfirmation::from(&detail.rule_set);
    app.set_maintenance_rule_state(user, &detail.rule_set.id, scryer_domain::MaintenanceRuleState::Enabled, Some(confirm), Some(0))
        .await
        .map_err(|e| format!("arm {name}: {e}"))?;
    Ok(detail.rule_set.id)
}

/// One cleanup cycle as the scheduler runs it: Plex sweep, rule evaluation, action handler.
async fn cleanup_pass(app: &AppUseCase) -> Result<(), String> {
    for job in [JobKey::MediaServerSignalSync, JobKey::MaintenanceRuleEvaluation, JobKey::LifecycleActionHandling] {
        app.run_scheduled_job_now(job, JobTriggerSource::Manual).await.map_err(|e| format!("{job:?}: {e}"))?;
    }
    Ok(())
}

/// Candidates and action runs, for an Err that explains itself.
async fn cleanup_state(app: &AppUseCase, user: &User) -> String {
    let candidates = app
        .list_maintenance_candidates(user, Default::default())
        .await
        .map(|v| {
            v.into_iter()
                .map(|c| format!("{}:{:?}/{}/{:?}", c.subject_label, c.candidate.state, c.candidate.state_reason, c.candidate.reason_codes))
                .collect::<Vec<_>>()
        });
    let runs = app.list_maintenance_action_runs(user, None, None, None).await.map(|v| {
        v.into_iter()
            .map(|r| format!("{}:{:?}/{:?}/{:?}/{}", r.subject_label, r.run.status, r.run.hold_reason, r.run.error, r.run.detail))
            .collect::<Vec<_>>()
    });
    format!("candidates {candidates:?}; runs {runs:?}")
}

async fn backdate(flow: &Flow, title_id: &str, days: i64) -> Result<(), String> {
    let at = (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339();
    sqlx::query("UPDATE titles SET created_at = ? WHERE id = ?")
        .bind(at)
        .bind(title_id)
        .execute(&flow.ctx.db.pool)
        .await
        .map_err(|e| format!("backdate: {e}"))
        .map(|_| ())
}

/// A second approved request by the same requester, for `title_id` (a copy of `request_id`'s row).
async fn copy_request(flow: &Flow, request_id: &str, title_id: &str) -> Result<(), String> {
    let mut tx = flow.ctx.db.pool.begin().await.map_err(|e| e.to_string())?;
    for (sql, binds) in [
        ("CREATE TEMP TABLE flow_req AS SELECT * FROM media_requests WHERE id = ?", vec![request_id]),
        (
            "UPDATE flow_req SET id = 'copy-' || id, identity_fingerprint = identity_fingerprint || '-copy', created_title_id = ?",
            vec![title_id],
        ),
        ("INSERT INTO media_requests SELECT * FROM flow_req", vec![]),
        ("DROP TABLE flow_req", vec![]),
    ] {
        let mut q = sqlx::query(sql);
        for b in binds {
            q = q.bind(b);
        }
        q.execute(&mut *tx).await.map_err(|e| format!("copy request: {e}"))?;
    }
    tx.commit().await.map_err(|e| e.to_string())
}

/// A movie added and imported by the flow (runtime shortened for the 20 s fixture). Returns the
/// title and its imported file.
async fn imported_movie(flow: &Flow, name: &str, tmdb: &str, item: &str) -> Result<(Title, PathBuf), String> {
    let title = flow.add_movie(name, tmdb).await;
    let path = import_into(flow, &title, item).await?;
    Ok((title, path))
}

async fn import_into(flow: &Flow, title: &Title, item: &str) -> Result<PathBuf, String> {
    flow.shorten(title).await;
    let release = format!("{}.2024.1080p.BluRay.x264-FAKEGRP", title.name.replace(' ', "."));
    let r = import_movie(flow, title, &release, item, 1080).await;
    r.dest_path.map(PathBuf::from).ok_or_else(|| format!("{} not imported: {:?} {:?}", title.name, r.decision, r.error_message))
}

/// Requested movie: watched by its requester and added > 30 days ago, or added > 60 days ago.
/// Each "kept" case is first run just under its bound, then pushed over it in the same flow, so
/// a kept title is a decision, not a cleanup that never ran.
async fn c0014_movies() -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    use scryer_domain::MediaServerPlaybackEntityKind::Title as T;
    let item = watchlist_item("movie-1", "Invented Movie", 2024, scryer_plugin_sdk::ListMediaKind::Movie, &[("tmdb", "9101")]);
    let (flow, _, requests) = watchlist_sync(MediaFacet::Movie, "monitored", item, true, RouteOverrides::default()).await?;
    let request = requests.first().ok_or("no request")?.clone();
    let member = request.created_by_user_id.clone();
    let watched_id = request.created_title_id.clone().ok_or("the request created no title")?;
    let watched = flow.app.get_title(&flow.user, &watched_id).await.map_err(|e| e.to_string())?.ok_or("no requested title")?;
    let tmdb = watched.external_ids.iter().find(|e| e.source == "tmdb").map(|e| e.value.clone()).ok_or("requested title has no tmdb id")?;
    let watched_file = import_into(&flow, &watched, "w14").await?;
    // requested too, watched only by someone else
    let (aged, aged_file) = imported_movie(&flow, "Invented Movie Two", "9201", "a14").await?;
    copy_request(&flow, &request.id, &aged.id).await?;
    // watched by the member, old, never requested
    let (plain, plain_file) = imported_movie(&flow, "Invented Movie Three", "9202", "p14").await?;

    let plex = FakePlexServer::default();
    plex.set_played("plex-member", vec![played("px-w", Some(&tmdb), None, 1), played("px-p", Some("9202"), None, 1)]);
    plex.set_played("plex-admin", vec![played("px-a", Some("9201"), None, 1)]);
    let app = cleanup_app(&flow, &plex, &[(&member, "plex-member"), (&flow.user.id, "plex-admin")]).await?;
    map_plex_items(&flow, &[(T, &watched.id, "px-w"), (T, &aged.id, "px-a"), (T, &plain.id, "px-p")]).await?;
    let rego = format!(
        "match if {{\n\tinput.facts.requested\n\tinput.facts.watched_by_any_requester\n\t{}\n}}\n\n\
         match if {{\n\tinput.facts.requested\n\t{}\n}}\n",
        older_than("added_at", 30),
        older_than("added_at", 60)
    );
    cleanup_rule(&app, &flow.user, Default::default(), "requested movies", &rego, scryer_application::maintenance_rules::MaintenanceActionKind::DeleteTitleAndFiles).await?;

    let exists = |id: String| {
        let app = app.clone();
        let user = flow.user.clone();
        async move { app.get_title(&user, &id).await.ok().flatten().is_some() }
    };
    let mut bad = Vec::new();
    for (id, days) in [(&watched.id, 29), (&aged.id, 59), (&plain.id, 90)] {
        backdate(&flow, id, days).await?;
    }
    cleanup_pass(&app).await?;
    for (t, f, what) in [(&watched, &watched_file, "watched, added 29 days ago"), (&aged, &aged_file, "unwatched by its requester, added 59 days ago")] {
        if !exists(t.id.clone()).await || !f.is_file() {
            bad.push(format!("{what}: removed too early"));
        }
    }
    backdate(&flow, &watched.id, 31).await?;
    backdate(&flow, &aged.id, 61).await?;
    cleanup_pass(&app).await?;
    for (t, f, what) in [(&watched, &watched_file, "watched by its requester, added 31 days ago"), (&aged, &aged_file, "requested, added 61 days ago")] {
        if exists(t.id.clone()).await || f.exists() {
            bad.push(format!("{what}: not removed (title {}, file {})", exists(t.id.clone()).await, f.exists()));
        }
    }
    if !exists(plain.id.clone()).await || !plain_file.is_file() {
        bad.push("a movie nobody requested was removed".into());
    }
    let after = flow
        .app
        .list_media_requests(&flow.user, scryer_application::ListMediaRequestsInput::default())
        .await
        .map_err(|e| e.to_string())?;
    // Seerr: the request is cleared, so the movie can be requested again. Scryer keeps the row
    // (Approved) detached from the removed title; only pending rows block a new request.
    if let Some(r) = after.iter().find(|r| r.id == request.id && r.created_title_id.is_some()) {
        bad.push(format!("request still points at title {:?}", r.created_title_id));
    }
    if !bad.is_empty() {
        bad.push(cleanup_state(&app, &flow.user).await);
    }
    ensure(bad.is_empty(), || bad.join("; "))
}

/// The invented show with one season-1 file on disk per air-date offset. Returns the title id and
/// the files, in episode order.
async fn seed_show_files(
    flow: &Flow,
    offsets: &[i64],
) -> Result<(&'static str, Vec<PathBuf>), String> {
    use scryer_application::InsertMediaFileInput;
    flow.set_root(MediaFacet::Series).await;
    let show = seed_show(flow, offsets).await?;
    let folder = flow.media.path().join("Made Up Show");
    sqlx::query("UPDATE titles SET folder_path = ? WHERE id = ?")
        .bind(folder.display().to_string())
        .bind(show)
        .execute(&flow.ctx.db.pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    for ep in 1..=offsets.len() {
        let path = folder.join("Season 01").join(format!("Made Up Show - S01E{ep:02}.mkv"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"video").unwrap();
        let id = flow
            .ctx
            .media_files
            .insert_media_file(&InsertMediaFileInput {
                title_id: show.into(),
                file_path: path.display().to_string(),
                size_bytes: 5,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("episode file: {e}"))?;
        flow.ctx.link_primary_file_to_episode(show, &id, &format!("flow-s01e{ep:02}")).await.map_err(|e| e.to_string())?;
        files.push(path);
    }
    Ok((show, files))
}

/// Watched episode, last viewed > 7 days ago: its file goes and the episode is unmonitored.
async fn c0014_episode() -> Outcome {
    use scryer_domain::MediaServerPlaybackEntityKind::Episode as E;
    let flow = Flow::new().await;
    let (_, files) = seed_show_files(&flow, &[-30, -23]).await?;
    let plex = FakePlexServer::default();
    plex.set_played("plex-admin", vec![played("px-e1", None, Some(("4242", 1)), 8), played("px-e2", None, Some(("4242", 2)), 3)]);
    let app = cleanup_app(&flow, &plex, &[(&flow.user.id, "plex-admin")]).await?;
    map_plex_items(&flow, &[(E, "flow-s01e01", "px-e1"), (E, "flow-s01e02", "px-e2")]).await?;
    let rego = format!("match if {{\n\tcount(input.facts.watched_by_user_ids) > 0\n\t{}\n}}\n", older_than("last_watched_at", 7));
    cleanup_rule(
        &app,
        &flow.user,
        scryer_domain::MaintenanceRuleSubjectKind::Episode,
        "watched episodes",
        &rego,
        scryer_application::maintenance_rules::MaintenanceActionKind::UnmonitorScopeDeleteFiles,
    )
    .await?;
    cleanup_pass(&app).await?;
    let monitored = |id: &'static str| {
        let pool = flow.ctx.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT monitored FROM episodes WHERE id = ?").bind(id).fetch_one(&pool).await.map(|m| m != 0).unwrap_or(true)
        }
    };
    let mut bad = Vec::new();
    if files[0].exists() || monitored("flow-s01e01").await {
        bad.push(format!("episode watched 8 days ago: file kept {}, monitored {}", files[0].exists(), monitored("flow-s01e01").await));
    }
    if !files[1].is_file() || !monitored("flow-s01e02").await {
        bad.push("episode watched 3 days ago was cleaned up".into());
    }
    if !bad.is_empty() {
        bad.push(cleanup_state(&app, &flow.user).await);
    }
    ensure(bad.is_empty(), || bad.join("; "))
}

// ---------------------------------------------------------------------------
// D155: Maintainerr behaviours that need the real request, media file and play
// stores. Suite `maintenance_cleanup`: MNT-MAINTENANCE-0155, 0256 (reference)
// and 5006..5011, 5014..5016 (our two captured rule groups, read at run time
// from `corpus/captured/maintainerr/config/rules.json`; no captured value here).
//
// The captured rules are translated condition by condition (`condition`), one
// Rego body per section, and evaluated by the rule preview, which reads the
// same facts as the scheduled pass. `firstVal` [app, property] -> fact:
//
// | Maintainerr | Scryer |
// |---|---|
// | [0,1] Plex seenBy CONTAINS [3,0] Seerr addUser | `watched_by_any_requester`, read through `input.observations`: a requester with no linked Plex account makes the fact unknown and the engine would hold the whole rule (D35), where Maintainerr's second section still decides |
// | [3,6] Seerr isRequested EQUALS true | `requested` |
// | [3,4] Seerr mediaAddedAt BEFORE now - n s | `first_imported_at`, not `added_at`: Seerr dates the download, not the request |
// | [0,43] Plex isWatched EQUALS true | `watched_by_anyone` |
// | [0,7] Plex lastViewedAt BEFORE now - n s | `last_watched_by_anyone_at` |
//
// Any other shape fails the case. "On or before" and "before" are one second
// apart; the probes sit a day to either side of the captured bound.
// ---------------------------------------------------------------------------

/// One captured condition: its Rego line and, for an age condition, the bound in days.
fn condition(rule: &serde_json::Value) -> Result<(String, Option<i64>), String> {
    use serde_json::json;
    let days = || -> Result<i64, String> {
        let seconds: i64 = rule["customVal"]["value"]
            .as_str()
            .and_then(|v| v.parse().ok())
            .ok_or("an age rule without a number")?;
        if seconds % 86_400 == 0 {
            Ok(seconds / 86_400)
        } else {
            Err("an age bound that is not whole days".into())
        }
    };
    let is_true = rule["customVal"]["value"] == "1";
    let first = &rule["firstVal"];
    match rule["action"].as_i64() {
        Some(4) if *first == json!([0, 1]) && rule["lastVal"] == json!([3, 0]) => Ok((
            "input.observations.watched_by_any_requester.value == true".into(),
            None,
        )),
        Some(2) if *first == json!([3, 6]) && is_true => Ok(("input.facts.requested".into(), None)),
        Some(2) if *first == json!([0, 43]) && is_true => {
            Ok(("input.facts.watched_by_anyone".into(), None))
        }
        Some(5) if *first == json!([3, 4]) => {
            Ok((older_than("first_imported_at", days()?), Some(days()?)))
        }
        Some(5) if *first == json!([0, 7]) => Ok((
            older_than("last_watched_by_anyone_at", days()?),
            Some(days()?),
        )),
        _ => Err("no translation for a captured rule".into()),
    }
}

/// The captured rule group over `data_type` media, as `(section, condition, bound)` in rule order.
fn captured_group(data_type: &str) -> Result<Vec<(i64, String, Option<i64>)>, String> {
    let groups: Vec<serde_json::Value> =
        scryer_parity::corpus("corpus/captured/maintainerr/config/rules.json");
    let group = groups
        .iter()
        .find(|g| g["dataType"] == data_type)
        .ok_or("no captured rule group of this type")?;
    let mut rules = Vec::new();
    for rule in group["rules"]
        .as_array()
        .ok_or("a rule group without rules")?
    {
        let json = &rule["ruleJson"];
        let section = json["section"].as_i64().ok_or("a rule without a section")?;
        // inside a section only AND has a translation, between sections only OR
        let first_of_section = !rules.iter().any(|(s, _, _)| *s == section);
        let operator = json["operator"].as_str();
        if (first_of_section && section > 0 && operator == Some("0"))
            || (!first_of_section && operator != Some("0"))
        {
            return Err("no translation for a captured rule operator".into());
        }
        let (line, days) = condition(json)?;
        rules.push((section, line, days));
    }
    Ok(rules)
}

/// One `match` body per section.
fn group_rego(rules: &[(i64, String, Option<i64>)]) -> String {
    let mut sections: std::collections::BTreeMap<i64, Vec<&str>> = Default::default();
    for (section, line, _) in rules {
        sections.entry(*section).or_default().push(line);
    }
    sections
        .values()
        .map(|lines| format!("match if {{\n\t{}\n}}\n", lines.join("\n\t")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The unsaved rule `rego` over `titles`: every subject's verdict and facts, by subject id.
async fn preview(
    app: &AppUseCase,
    user: &User,
    subject_kind: scryer_domain::MaintenanceRuleSubjectKind,
    rego: &str,
    titles: Vec<String>,
) -> Result<
    std::collections::BTreeMap<
        String,
        scryer_application::maintenance_rules::MaintenancePreviewTitleResult,
    >,
    String,
> {
    use scryer_application::maintenance_rules::{
        MaintenanceActionDefinition, MaintenanceActionKind, MaintenanceActionSpec,
        MaintenancePreviewMatcher, MaintenancePreviewRequest, MaintenancePreviewSelection,
    };
    let action = match subject_kind {
        scryer_domain::MaintenanceRuleSubjectKind::Episode => {
            MaintenanceActionKind::UnmonitorScopeDeleteFiles
        }
        _ => MaintenanceActionKind::DeleteTitleAndFiles,
    };
    let result = app
        .preview_maintenance_rule(
            user,
            MaintenancePreviewRequest {
                matcher: MaintenancePreviewMatcher::Inline {
                    library_ids: Vec::new(),
                    subject_kind,
                    rego_source: rego.into(),
                    action_definition: MaintenanceActionDefinition::Legacy(
                        MaintenanceActionSpec::new(action),
                    ),
                    grace_days: 0,
                    storage_root_id: None,
                },
                selection: MaintenancePreviewSelection::Titles(titles),
            },
        )
        .await
        .map_err(|e| format!("preview: {e}"))?;
    if let Some(error) = result.titles.iter().find_map(|t| t.error.as_ref()) {
        return Err(format!("the rule failed: {error}"));
    }
    Ok(result
        .titles
        .into_iter()
        .map(|t| (t.subject_id.clone(), t))
        .collect())
}

/// The subjects `rego` matches must be exactly `want` (of the named subjects).
async fn expect_matches(
    app: &AppUseCase,
    user: &User,
    subject_kind: scryer_domain::MaintenanceRuleSubjectKind,
    rego: &str,
    titles: Vec<String>,
    subjects: &[(&str, &str)],
    want: &[&str],
) -> Outcome {
    let seen = preview(app, user, subject_kind, rego, titles).await?;
    if let Some((name, _)) = subjects.iter().find(|(_, id)| !seen.contains_key(*id)) {
        return Err(format!("{name} was not evaluated"));
    }
    let got: Vec<&str> = subjects
        .iter()
        .filter(|(_, id)| {
            seen[*id].outcome == Some(scryer_rules::maintenance::MaintenanceOutcome::Match)
        })
        .map(|(name, _)| *name)
        .collect();
    ensure(got == want, || {
        let facts: Vec<_> = subjects
            .iter()
            .map(|(name, id)| (name, &seen[*id].outcome, &seen[*id].facts))
            .collect();
        format!("matched {got:?}, want {want:?}; {facts:?}")
    })
}

/// 5006..5011, the movie group. Four movies on disk:
/// `watched` (requested, watched by its requester), `aged` (requested by the same member, watched
/// only by someone else), `unlinked` (requested by a user with no Plex account, unwatched) and
/// `plain` (never requested, watched by the member, older than every bound).
/// `rule` picks the condition: `None` the whole group, `Some(i)` the i-th captured rule.
async fn mnt_movie_group(rule: Option<usize>) -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    use scryer_application::UserRepository;
    let rules = captured_group("movie")?;
    let bound = |section: i64| {
        rules
            .iter()
            .filter(|(s, _, _)| *s == section)
            .find_map(|(_, _, days)| *days)
            .ok_or("a section without an age bound")
    };
    let (first, second) = (bound(0)?, bound(1)?);
    ensure(first + 1 < second, || {
        "the probes need the first bound below the second".into()
    })?;

    let item = watchlist_item(
        "movie-1",
        "Invented Movie",
        2024,
        scryer_plugin_sdk::ListMediaKind::Movie,
        &[("tmdb", "9101")],
    );
    let (flow, _, requests) = watchlist_sync(
        MediaFacet::Movie,
        "monitored",
        item,
        true,
        RouteOverrides::default(),
    )
    .await?;
    let request = requests.first().ok_or("no request")?.clone();
    let member = request.created_by_user_id.clone();
    let watched = request
        .created_title_id
        .clone()
        .ok_or("the request created no title")?;
    let title = flow
        .app
        .get_title(&flow.user, &watched)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no requested title")?;
    let tmdb = title
        .external_ids
        .iter()
        .find(|e| e.source == "tmdb")
        .map(|e| e.value.clone())
        .ok_or("requested title has no tmdb id")?;
    let aged = flow.add_movie("Invented Movie Two", "9201").await.id;
    let unlinked = flow.add_movie("Invented Movie Three", "9202").await.id;
    let plain = flow.add_movie("Invented Movie Four", "9203").await.id;
    let stranger = User::new_admin("flow-unlinked");
    flow.ctx
        .users
        .create(stranger.clone())
        .await
        .map_err(|e| e.to_string())?;
    copy_request(&flow, &request.id, &aged).await?;
    copy_request(&flow, &format!("copy-{}", request.id), &unlinked).await?;
    sqlx::query("UPDATE media_requests SET created_by_user_id = ? WHERE created_title_id = ?")
        .bind(&stranger.id)
        .bind(&unlinked)
        .execute(&flow.ctx.db.pool)
        .await
        .map_err(|e| e.to_string())?;
    let subjects = [
        ("watched", watched.as_str()),
        ("aged", aged.as_str()),
        ("unlinked", unlinked.as_str()),
        ("plain", plain.as_str()),
    ];
    for (name, id) in subjects {
        flow.ctx
            .media_files
            .insert_media_file(&scryer_application::InsertMediaFileInput {
                title_id: id.into(),
                file_path: flow
                    .media
                    .path()
                    .join(format!("{name}/{name}.mkv"))
                    .display()
                    .to_string(),
                size_bytes: 5,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("movie file: {e}"))?;
    }
    let plex = FakePlexServer::default();
    plex.set_played(
        "plex-member",
        vec![
            played("px-w", Some(&tmdb), None, 1),
            played("px-p", Some("9203"), None, 1),
        ],
    );
    plex.set_played("plex-admin", vec![played("px-a", Some("9201"), None, 1)]);
    let app = cleanup_app(
        &flow,
        &plex,
        &[(&member, "plex-member"), (&flow.user.id, "plex-admin")],
    )
    .await?;
    app.run_scheduled_job_now(JobKey::MediaServerSignalSync, JobTriggerSource::Manual)
        .await
        .map_err(|e| format!("plex sweep: {e}"))?;

    let titles = || {
        subjects
            .iter()
            .map(|(_, id)| id.to_string())
            .collect::<Vec<_>>()
    };
    let rego = match rule {
        None => group_rego(&rules),
        Some(i) => group_rego(&rules[i..=i]),
    };
    // each title's download date a day short of its bound, then a day past it
    for past in [false, true] {
        let step = if past {
            "a day past the bounds"
        } else {
            "a day short of the bounds"
        };
        let shift = if past { 1 } else { -1 };
        let ages = [first + shift, second + shift, second + shift, second + 30];
        for ((_, id), days) in subjects.iter().zip(ages) {
            sqlx::query("UPDATE media_files SET created_at = ? WHERE title_id = ?")
                .bind((chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339())
                .bind(id)
                .execute(&flow.ctx.db.pool)
                .await
                .map_err(|e| format!("backdate file: {e}"))?;
        }
        let want: Vec<&str> = match rule.map(|i| (&rules[i].1, rules[i].2)) {
            None if past => vec!["watched", "aged", "unlinked"],
            None => vec![],
            // an age rule alone: every title whose file is older than its bound
            Some((_, Some(days))) => subjects
                .iter()
                .zip(ages)
                .filter(|(_, age)| *age > days)
                .map(|((name, _), _)| *name)
                .collect(),
            Some((line, None)) if line.contains("watched_by_any_requester") => vec!["watched"],
            Some((_, None)) => vec!["watched", "aged", "unlinked"],
        };
        expect_matches(
            &app,
            &flow.user,
            Default::default(),
            &rego,
            titles(),
            &subjects,
            &want,
        )
        .await
        .map_err(|e| format!("{step}: {e}"))?;
    }
    Ok(())
}

/// 5014..5016, the episode group: a play of an account nobody linked a day past the bound, one a
/// day short of it, and an episode nobody played.
async fn mnt_episode_group(rule: Option<usize>) -> Outcome {
    let rules = captured_group("episode")?;
    let bound = rules
        .iter()
        .find_map(|(_, _, days)| *days)
        .ok_or("the group has no age bound")?;
    let flow = Flow::new().await;
    let (show, _) = seed_show_files(&flow, &[-30, -23, -16]).await?;
    let plex = FakePlexServer::default();
    plex.list_audience();
    plex.set_played(
        "plex-somebody",
        vec![
            played("px-e1", None, Some(("4242", 1)), bound + 1),
            played("px-e2", None, Some(("4242", 2)), bound - 1),
        ],
    );
    let app = cleanup_app(&flow, &plex, &[]).await?;
    app.run_scheduled_job_now(JobKey::MediaServerSignalSync, JobTriggerSource::Manual)
        .await
        .map_err(|e| format!("plex sweep: {e}"))?;
    let subjects = [
        ("long ago", "flow-s01e01"),
        ("recently", "flow-s01e02"),
        ("never", "flow-s01e03"),
    ];
    let (rego, want) = match rule {
        None => (group_rego(&rules), vec!["long ago"]),
        Some(i) => (
            group_rego(&rules[i..=i]),
            if rules[i].2.is_some() {
                vec!["long ago"]
            } else {
                vec!["long ago", "recently"]
            },
        ),
    };
    expect_matches(
        &app,
        &flow.user,
        scryer_domain::MaintenanceRuleSubjectKind::Episode,
        &rego,
        vec![show.into()],
        &subjects,
        &want,
    )
    .await
}

/// 0155: a movie DELETE with the request cleanup off leaves the request alone: same row, same
/// status, only its link to the removed title is gone.
async fn mnt_0155() -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    let item = watchlist_item(
        "movie-1",
        "Invented Movie",
        2024,
        scryer_plugin_sdk::ListMediaKind::Movie,
        &[("tmdb", "9101")],
    );
    let (flow, _, requests) = watchlist_sync(
        MediaFacet::Movie,
        "monitored",
        item,
        true,
        RouteOverrides::default(),
    )
    .await?;
    let request = requests.first().ok_or("no request")?.id.clone();
    let title = requests[0]
        .created_title_id
        .clone()
        .ok_or("the request created no title")?;
    let row = || async {
        sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT status, created_title_id FROM media_requests WHERE id = ?",
        )
        .bind(&request)
        .fetch_optional(&flow.ctx.db.pool)
        .await
        .map_err(|e| e.to_string())
    };
    let (status, linked) = row().await?.ok_or("no request row")?;
    ensure(linked.as_ref() == Some(&title), || {
        "setup: the request is not linked to its title".into()
    })?;
    let movie = flow
        .app
        .get_title(&flow.user, &title)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no requested title")?;
    import_into(&flow, &movie, "r14").await?;
    let app = cleanup_app(&flow, &FakePlexServer::default(), &[]).await?;
    let rego = "match if {\n\tinput.facts.requested\n}\n";
    let action = scryer_application::maintenance_rules::MaintenanceActionKind::DeleteTitleAndFiles;
    cleanup_rule(
        &app,
        &flow.user,
        Default::default(),
        "requested",
        rego,
        action,
    )
    .await?;
    cleanup_pass(&app).await?;
    if flow
        .app
        .get_title(&flow.user, &title)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err(format!(
            "the movie was not removed: {}",
            cleanup_state(&app, &flow.user).await
        ));
    }
    let after = row().await?;
    ensure(after == Some((status.clone(), None)), || {
        format!("the request was ({status:?}, linked), is now {after:?}")
    })
}

/// 0256: two requests of one title by the same user name that user once.
async fn mnt_0256() -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    let item = watchlist_item(
        "movie-1",
        "Invented Movie",
        2024,
        scryer_plugin_sdk::ListMediaKind::Movie,
        &[("tmdb", "9101")],
    );
    let (flow, _, requests) = watchlist_sync(
        MediaFacet::Movie,
        "monitored",
        item,
        true,
        RouteOverrides::default(),
    )
    .await?;
    let request = requests.first().ok_or("no request")?;
    let title = request
        .created_title_id
        .clone()
        .ok_or("the request created no title")?;
    copy_request(&flow, &request.id, &title).await?;
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM media_requests WHERE created_title_id = ?")
            .bind(&title)
            .fetch_one(&flow.ctx.db.pool)
            .await
            .map_err(|e| e.to_string())?;
    ensure(rows == 2, || {
        format!("setup: {rows} requests of the title, want 2")
    })?;
    let seen = preview(
        &flow.app,
        &flow.user,
        Default::default(),
        "match if {\n\tinput.facts.requested\n}\n",
        vec![title.clone()],
    )
    .await?;
    let facts = seen
        .get(&title)
        .and_then(|t| t.facts.as_ref())
        .ok_or("the title was not evaluated")?;
    let names = &facts["observations"]["requested_by_usernames"]["value"];
    ensure(*names == serde_json::json!(["flow-watcher"]), || {
        format!("requested by {names}, want the one user once")
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintenance_cleanup() {
    let Some(mut suite) = Suite::open("scryer::parity_flow::maintenance_cleanup") else {
        return;
    };
    macro_rules! go {
        ($id:literal, $f:expr) => {
            if suite.wants($id) {
                match run($f).await {
                    Ok(()) => suite.record($id, true, ""),
                    Err(why) => {
                        eprintln!("{}: {why}", $id);
                        suite.record($id, false, why)
                    }
                }
            }
        };
    }
    go!("MNT-MAINTENANCE-0155", mnt_0155());
    go!("MNT-MAINTENANCE-0256", mnt_0256());
    go!("MNT-MAINTENANCE-5006", mnt_movie_group(None));
    go!("MNT-MAINTENANCE-5007", mnt_movie_group(Some(0)));
    go!("MNT-MAINTENANCE-5008", mnt_movie_group(Some(1)));
    go!("MNT-MAINTENANCE-5009", mnt_movie_group(Some(2)));
    go!("MNT-MAINTENANCE-5010", mnt_movie_group(Some(3)));
    go!("MNT-MAINTENANCE-5011", mnt_movie_group(Some(4)));
    go!("MNT-MAINTENANCE-5014", mnt_episode_group(None));
    go!("MNT-MAINTENANCE-5015", mnt_episode_group(Some(0)));
    go!("MNT-MAINTENANCE-5016", mnt_episode_group(Some(1)));
    suite.finish();
}

async fn c0014() -> Outcome {
    let errs: Vec<String> = [c0014_movies().await, c0014_episode().await].into_iter().filter_map(Result::err).collect();
    ensure(errs.is_empty(), || errs.join(" | "))
}

/// Cleanup runs over four movies; around them sit files Scryer never imported, inside the root
/// and outside it. Each movie's own outcome proves the cleanup acted on it.
async fn c0015() -> Outcome {
    use scryer_application::maintenance_rules::MaintenanceActionKind;
    let flow = Flow::new().await;
    let root = flow.media.path().to_path_buf();
    let elsewhere = tempfile::tempdir().map_err(|e| e.to_string())?;
    let stub = |p: &Path| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"not ours").unwrap();
        p.to_path_buf()
    };
    // removed with its folder, as Radarr deletes a movie with files
    let (one, one_file) = imported_movie(&flow, "Invented Movie One", "9301", "c1").await?;
    // only its files go (the per-file action)
    let (two, two_file) = imported_movie(&flow, "Invented Movie Two", "9302", "c2").await?;
    // a recorded file that sits outside every root folder
    let (three, three_file) = imported_movie(&flow, "Invented Movie Three", "9303", "c3").await?;
    let outside_row = stub(&elsewhere.path().join("Invented Movie Three (2024)").join("Invented.Movie.Three.mkv"));
    flow.ctx
        .media_files
        .insert_media_file(&scryer_application::InsertMediaFileInput {
            title_id: three.id.clone(),
            file_path: outside_row.display().to_string(),
            size_bytes: 8,
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    // a title whose folder is outside every root folder
    let four = flow.add_movie("Invented Movie Four", "9304").await;
    let four_folder = elsewhere.path().join("Invented Movie Four (2024)");
    let outside_folder_file = stub(&four_folder.join("Invented.Movie.Four.mkv"));
    sqlx::query("UPDATE titles SET folder_path = ? WHERE id = ?")
        .bind(four_folder.display().to_string())
        .bind(&four.id)
        .execute(&flow.ctx.db.pool)
        .await
        .map_err(|e| e.to_string())?;

    let foreign = [
        stub(&root.join("foreign.mkv")),
        stub(&root.join("Other Movie (2023)").join("Other.Movie.2023.1080p.mkv")),
        stub(&two_file.parent().unwrap().join("Extras.mkv")),
        stub(&two_file.parent().unwrap().join("notes.txt")),
        outside_row.clone(),
        outside_folder_file.clone(),
    ];
    // the download the movies were imported from (hardlinked) is not Scryer's either
    let downloads: Vec<PathBuf> = walk(&root.join("downloads")).into_iter().filter(|p| p.is_file()).collect();
    if downloads.len() != 3 {
        return Err(format!("expected the three import sources under downloads, found {downloads:?}"));
    }

    let app = cleanup_app(&flow, &FakePlexServer::default(), &[]).await?;
    let names = |n: &[&str]| n.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
    let by_name = |n: &[&str]| format!("names := {{{}}}\n\nmatch if {{\n\tnames[input.subject.name]\n}}\n", names(n));
    cleanup_rule(&app, &flow.user, Default::default(), "delete", &by_name(&["Invented Movie One", "Invented Movie Three", "Invented Movie Four"]), MaintenanceActionKind::DeleteTitleAndFiles).await?;
    cleanup_rule(&app, &flow.user, Default::default(), "files", &by_name(&["Invented Movie Two"]), MaintenanceActionKind::UnmonitorTitleDeleteAllFiles).await?;
    cleanup_pass(&app).await?;

    let mut bad = Vec::new();
    for f in foreign.iter().chain(&downloads) {
        if !f.is_file() {
            bad.push(format!("foreign file removed: {}", f.display()));
        }
    }
    // witnesses: the cleanup did act on each movie
    if one_file.exists() || flow.app.get_title(&flow.user, &one.id).await.ok().flatten().is_some() {
        bad.push("movie one was not removed".into());
    }
    match flow.app.get_title(&flow.user, &two.id).await.ok().flatten() {
        Some(t) if !two_file.exists() && !t.monitored => {}
        t => bad.push(format!("movie two: file kept {}, monitored {:?}", two_file.exists(), t.map(|t| t.monitored))),
    }
    // the title and its file inside the root go; the recorded file outside the roots stays
    if three_file.exists() || flow.app.get_title(&flow.user, &three.id).await.ok().flatten().is_some() {
        bad.push("movie three was not removed".into());
    }
    // refused whole: the folder lies outside the roots
    let runs = app.list_maintenance_action_runs(&flow.user, None, None, None).await.map_err(|e| e.to_string())?;
    if !runs.iter().any(|r| r.run.title_id == four.id && r.run.error.as_deref().is_some_and(|e| e.contains("outside the configured root folders"))) {
        bad.push("movie four: no outside-roots refusal".into());
    }
    if !bad.is_empty() {
        bad.push(cleanup_state(&app, &flow.user).await);
    }
    ensure(bad.is_empty(), || bad.join("; "))
}

async fn c0016() -> Outcome {
    let g = grabbed_movie().await;
    let hash = g.hash()?;
    // First process: tracks the download while it is still running, then dies.
    let (token, handle) = g.poller();
    g.flow.qbit.set_progress(&hash, 40);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    token.cancel();
    let _ = handle.await;
    // Second process: the download finishes while Scryer is down.
    g.complete(&hash).await;
    let (token, handle) = g.poller();
    let imported = loop_until(|| async { !g.imported_paths().await.is_empty() }).await;
    token.cancel();
    let _ = handle.await;
    ensure(imported, || "after a restart the completed download was not imported".into())
}

async fn c0017() -> Outcome {
    let flow = Flow::new().await;
    let title = flow.add_movie("Invented Movie", "9005").await;
    flow.shorten(&title).await;
    let r = import_movie(&flow, &title, "Invented.Movie.2024.1080p.BluRay.x264-FAKEGRP", "d1", 1080).await;
    ensure(r.dest_path.is_some(), || "import failed".into())?;
    let file = flow.ctx.media_files.list_media_files_for_title(&title.id).await.unwrap().into_iter().next().ok_or("no media file row")?;
    mount_gateway_resolve(&flow, "movie").await;
    mount_gateway_movie_titles(&flow).await;
    // cleanup removes the file behind Scryer's back; the next rescan notices
    std::fs::remove_file(&file.file_path).map_err(|e| format!("remove file: {e}"))?;
    flow.app.scan_title_library(&flow.user, &title.id).await.map_err(|e| format!("rescan: {e}"))?;
    let after = flow.app.get_title(&flow.user, &title.id).await.unwrap().ok_or("title gone")?;
    ensure(!after.monitored, || "movie still monitored after its file was deleted".into())
}

async fn run<F: Future<Output = Outcome> + Send + 'static>(f: F) -> Outcome {
    match tokio::spawn(f).await {
        Ok(o) => o,
        Err(e) if e.is_panic() => {
            let p = e.into_panic();
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            Err(format!("panicked: {msg}"))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The metadata gateway answers resolveTitles / listMovieTargets for any one item.
async fn mount_gateway_resolve(flow: &Flow, smg_kind: &str) {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, ResponseTemplate};
    Mock::given(method("GET"))
        .and(path("/graphql"))
        .and(query_param("operationName", "ResolveTitles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": {"resolveTitles": [{
            "ref_index": 0, "resolved": true, "title_id": 4242, "kind": smg_kind,
            "primary_source": "tmdb", "redirected_from": null, "created": false,
            "external_ids": [], "reason": ""
        }]}})))
        .with_priority(1)
        .mount(&flow.ctx.smg_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/graphql"))
        .and(query_param("operationName", "ListMovieTargets"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"data": {"listMovieTargets": [{"movie_id": 4242, "parents": []}]}}),
        ))
        .with_priority(1)
        .mount(&flow.ctx.smg_server)
        .await;

}

/// A rescan refreshes the movie's metadata (`titles`); answer it with a bare movie.
async fn mount_gateway_movie_titles(flow: &Flow) {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, ResponseTemplate};
    Mock::given(method("GET"))
        .and(path("/graphql"))
        .and(query_param("operationName", "Titles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": {"titles": {
            "movies": [{
                "id": 4242, "kind": "movie", "primary_source": "tmdb", "tmdb_id": 9005,
                "tvdb_id": 4242, "name": "Invented Movie", "slug": "invented-movie", "year": 2024,
                "status": "released", "overview": "", "poster_url": "", "language": "eng",
                "runtime_minutes": 1, "sort_title": "invented movie", "imdb_id": "",
                "studio": "", "tmdb_release_date": "2024-03-01"
            }],
            "series": [], "missing_ids": [], "redirects": []
        }}})))
        .with_priority(1)
        .mount(&flow.ctx.smg_server)
        .await;
}

/// What a Seerr server entry carries per request that Scryer keeps on the list route.
#[derive(Default)]
struct RouteOverrides {
    tags: Vec<String>,
    use_season_folders: Option<bool>,
    min_availability: Option<String>,
}

/// A watchlist item is synced by the list-sync job for a Plex member who may
/// request and has auto-approve (Seerr's default permissions). Returns the
/// requests the member ends up with.
async fn watchlist_sync(
    facet: MediaFacet,
    monitor_type: &str,
    item: scryer_plugin_sdk::ListPluginItem,
    movie_ids: bool,
    route: RouteOverrides,
) -> Result<(Flow, String, Vec<scryer_domain::MediaRequest>), String> {
    watchlist_sync_on(Flow::new().await, facet, monitor_type, item, movie_ids, route).await
}

// fork (P74): the body of `watchlist_sync`, on a given flow
async fn watchlist_sync_on(
    flow: Flow,
    facet: MediaFacet,
    monitor_type: &str,
    item: scryer_plugin_sdk::ListPluginItem,
    movie_ids: bool,
    route: RouteOverrides,
) -> Result<(Flow, String, Vec<scryer_domain::MediaRequest>), String> {
    use scryer_domain::*;
    use scryer_application::UserRepository;
    use scryer_infrastructure_library::media::lists::ListStore;
    use scryer_application::lists::{ListSubscriptionRepository, UserListAccountRepository};
    use flow_fakes_support::plex::{FakePlexWatchlist, FakePlexWatchlistProvider, WATCHLIST_SOURCE};

    let kind = facet.clone();
    mount_gateway_resolve(&flow, if movie_ids { "movie" } else { "series" }).await;

    let mut member = User::new_admin("flow-watcher");
    member.authorization.app = AppPermissionMask::NONE;
    member.authorization.default_library = LibraryPermissionMask::from_permissions([
        LibraryPermission::View,
        LibraryPermission::Request,
        LibraryPermission::AutoApproveRequests,
    ]);
    flow.ctx.users.create(member.clone()).await.map_err(|e| e.to_string())?;
    scryer_application::LibraryRepository::set_grants_for_user(
        &flow.ctx.libraries,
        &member.id,
        vec![LibraryGrant {
            user_id: member.id.clone(),
            library_id: default_library_id_for_facet(&facet),
            permissions: LibraryPermissionMask::from_permissions([
                LibraryPermission::View,
                LibraryPermission::Request,
                LibraryPermission::AutoApproveRequests,
            ]),
        }],
    )
    .await
    .map_err(|e| e.to_string())?;
    let root_id = flow.set_root(facet.clone()).await;
    // list routes keep only registry-defined tags
    for tag in &route.tags {
        flow.app.create_title_tag_definition(&flow.user, tag, None).await.map_err(|e| e.to_string())?;
    }

    let fake = FakePlexWatchlist::new("plex");
    fake.set_items(vec![item]);
    let store = Arc::new(ListStore::new(flow.ctx.db.datastore(), flow.ctx.db.encryption_key_state()));
    let app = flow.app.with_test_overrides(|b| {
        b.with_list_store(store.clone())
            .with_list_plugin_provider(Arc::new(FakePlexWatchlistProvider(fake.clone())))
    });
    let now = chrono::Utc::now();
    UserListAccountRepository::create(
        store.as_ref(),
        UserListAccount {
            id: "flow-account".into(),
            user_id: member.id.clone(),
            provider: "plex".into(),
            external_user_id: "flow-plex-user".into(),
            username: "flow-plex-user".into(),
            display_name: None,
            credential: ListAccountCredential { access_token: "flow-token".into(), ..Default::default() },
            status: UserListAccountStatus::Active,
            error_message: None,
            linked_at: now,
            last_used_at: None,
            last_refresh_at: None,
            updated_at: now,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    // Seerr's default permissions carry auto-approve; here that is the Auto policy
    scryer_application::lists::UserListPolicyRepository::set(
        store.as_ref(),
        UserListPolicy {
            user_id: member.id.clone(),
            policy: ListPolicy::Auto,
            updated_by_user_id: None,
            updated_at: now,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    ListSubscriptionRepository::create(
        store.as_ref(),
        ListSubscription {
            id: "flow-watchlist".into(),
            scope: ListScope::Personal,
            owner_user_id: member.id.clone(),
            source: ListSource {
                provider: "plex".into(),
                source_type: WATCHLIST_SOURCE.into(),
                params: Default::default(),
                origin: ListSourceOrigin::ProviderFetch,
            },
            name: "Watchlist".into(),
            provider_url: None,
            kinds: vec![kind.clone()],
            enabled: true,
            mode: ListMode::Request,
            routes: vec![ListRoute {
                kind: kind.clone(),
                library_id: default_library_id_for_facet(&kind),
                quality_profile_id: None,
                root_folder_id: None,
                monitor_type: monitor_type.into(),
                min_availability: route.min_availability,
                use_season_folders: route.use_season_folders,
                release_numbering: None,
                tags: route.tags,
            }],
            filters: Vec::new(),
            max_per_sync: None,
            on_leave: ListOnLeave::Keep,
            interval_seconds: 900,
            sync: ListSyncStatus { next_at: Some(now - chrono::Duration::seconds(1)), ..Default::default() },
            counts: ListCounts::default(),
            credential_id: Some("flow-account".into()),
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    app.run_scheduled_job_now(scryer_application::JobKey::ListSync, scryer_application::JobTriggerSource::Manual)
        .await
        .map_err(|e| format!("list sync job: {e}"))?;
    if fake.fetched().is_empty() {
        return Err("the sync never fetched the watchlist".into());
    }
    let requests = app
        .list_media_requests(&flow.user, scryer_application::ListMediaRequestsInput::default())
        .await
        .map_err(|e| e.to_string())?;
    if requests.is_empty() {
        let sub = ListSubscriptionRepository::get_by_id(store.as_ref(), "flow-watchlist").await.ok().flatten();
        let m = scryer_application::lists::ListMembershipRepository::list_active_by_subscription(store.as_ref(), "flow-watchlist").await;
        return Err(format!("no request; sync: {:?}; members: {:?}", sub.map(|s| s.sync), m.map(|v| v.into_iter().map(|r| (r.state, r.state_reason)).collect::<Vec<_>>())));
    }
    Ok((flow, root_id, requests))
}

async fn c0001() -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    let item = watchlist_item("movie-1", "Invented Movie", 2024, scryer_plugin_sdk::ListMediaKind::Movie, &[("tmdb", "9101")]);
    let requests = watchlist_sync(MediaFacet::Movie, "monitored", item, true, RouteOverrides::default()).await?.2;
    ensure(
        requests.len() == 1 && requests[0].status == scryer_domain::MediaRequestStatus::Approved,
        || format!("expected one approved request, got {:?}", requests.iter().map(|r| (&r.title, r.status)).collect::<Vec<_>>()),
    )
}

async fn c0002() -> Outcome {
    use flow_fakes_support::plex::watchlist_item;
    let item = watchlist_item("series-1", "Invented Show", 2024, scryer_plugin_sdk::ListMediaKind::Series, &[("tmdb", "9102")]);
    let requests = watchlist_sync(MediaFacet::Series, "allepisodes", item, false, RouteOverrides::default()).await?.2;
    ensure(
        requests.len() == 1
            && requests[0].status == scryer_domain::MediaRequestStatus::Approved
            && requests[0].requested_monitor_type.as_deref() == Some("allepisodes")
            && requests[0].requested_monitor_selection.is_none(),
        || format!("expected one approved all-seasons request, got {requests:?}"),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stack_flow() {
    if std::env::var_os("FLOW_TRACE").is_some_and(|v| !v.is_empty()) {
        tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).with_writer(std::io::stderr).init();
    }
    let mut suite = Suite::new("scryer::parity_flow::stack_flow");
    macro_rules! go {
        ($id:literal, $f:expr) => {
            if suite.wants($id) {
                match run($f).await {
                    Ok(()) => suite.record($id, true, ""),
                    Err(why) => {
                        eprintln!("{}: {why}", $id);
                        suite.record($id, false, why)
                    }
                }
            }
        };
    }
    go!("STK-FLOW-0001", c0001());
    go!("STK-FLOW-0002", c0002());
    go!("STK-FLOW-0003", c0003());
    go!("STK-FLOW-0004", c0004());
    go!("STK-FLOW-0005", c0005());
    go!("STK-FLOW-0006", c0006());
    go!("STK-FLOW-0007", c0007());
    go!("STK-FLOW-0008", c0008());
    go!("STK-FLOW-0009", c0009());
    go!("STK-FLOW-0010", c0010());
    go!("STK-FLOW-0011", c0011());
    go!("STK-FLOW-0012", c0012());
    go!("STK-FLOW-0013", c0013());
    go!("STK-FLOW-0014", c0014());
    go!("STK-FLOW-0015", c0015());
    go!("STK-FLOW-0016", c0016());
    go!("STK-FLOW-0017", c0017());
    suite.finish();
}

// ---------------------------------------------------------------------------
// P54 (groups maintenance-32 and maintenance-35): the automatic subtitle search
// cycle against Bazarr's source-derived and config behaviours. Suite
// `subtitle_cycle`: BAZ-SUBTITLES-0001, 0002, 0003, 0011 (reference source,
// `parity/catalogue/subtitles.bazarr.yaml`) and BAZ-SUBTITLES-5025 (captured
// config, read at run time). Same app, fakes and `SubtitleSearch` job as
// STK-FLOW-0009; a failed check carries the reason as its detail.
//
// Translation: a Bazarr "search" is one provider query of the cycle
// (`FakeSubs::queries`); a "saved" subtitle is a `subtitle_downloads` row.
// 0001 maps the config row's `disabled_until` (what the cycle checks before
// using a provider) to Bazarr's throttle expiry.
// 0011: the fake answers outside the asked languages (`set_leaky`); the host
// path (`search_subtitle_providers_reporting`, the plugin adapter) has no
// language filter, so the case depends on the host dropping such hits.
// D155: 5004 (enabled providers), 5024 (the series half of 5025), 5026 (single
// language), all read from the captured settings at run time, and
// BAZ-NOTIFY-5002: Bazarr's Plex item refresh after a download is Scryer's
// `subtitle_downloaded` notification to the connected media server. The refresh
// request itself is the Plex plugin's (an external artifact); compared is that
// the connection is told, and of which file. The 'added' date reset is off and
// has no counterpart.
// The event-time half of 5024/5025 (search on Radarr/Sonarr events, not
// deferred) is the default `subtitles.auto_download_on_import` = false; the
// flow app sets that setting itself, so it is not probed here.
// ---------------------------------------------------------------------------

async fn subtitle_title(flow: &Flow, name: &str, tmdb: &str, item: &str) -> Result<Title, String> {
    let title = flow.add_movie(name, tmdb).await;
    import_into(flow, &title, item).await?;
    Ok(title)
}

async fn subtitle_rows(flow: &Flow, title: &Title) -> Result<Vec<scryer_domain::SubtitleDownload>, String> {
    SubtitleDownloadRepository::list_for_title(&flow.ctx.library_state, &title.id).await.map_err(|e| e.to_string())
}

async fn subtitle_cycle_once(app: &AppUseCase) -> Outcome {
    app.run_scheduled_job_now(JobKey::SubtitleSearch, JobTriggerSource::ScheduledInterval)
        .await
        .map_err(|e| format!("subtitle job: {e}"))
}

async fn set_subtitle_languages(app: &AppUseCase, user: &User, languages: Vec<SubtitleLanguagePref>) -> Outcome {
    app.update_subtitle_settings(
        user,
        UpdateSubtitleSettings {
            enabled: true,
            languages,
            auto_download_on_import: false,
            minimum_score_series: 90,
            minimum_score_movie: 70,
            search_interval_hours: 6,
            include_ai_translated: false,
            include_machine_translated: false,
            sync_enabled: false,
            sync_threshold_series: 90,
            sync_threshold_movie: 70,
            sync_max_offset_seconds: 60,
        },
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// 0001: a provider throttled until a later time is left out of the search;
/// once that time passes it is used again; with none left nothing is searched.
async fn baz_0001() -> Outcome {
    let flow = Flow::new().await;
    subtitle_title(&flow, "Invented Movie", "9010", "t1").await?;
    let (app, subs) = with_subtitles(&flow).await?;
    subs.set_offers(Vec::new());
    let configs = SubtitleProviderConfigStore::new(flow.ctx.db.datastore(), flow.ctx.db.encryption_key_state());
    let throttle = |until: Option<chrono::DateTime<chrono::Utc>>| {
        configs.update(SubtitleProviderConfigUpdate { id: "flow-subs".into(), disabled_until: Some(until), ..Default::default() })
    };
    throttle(Some(chrono::Utc::now() + chrono::Duration::hours(1))).await.map_err(|e| e.to_string())?;
    subtitle_cycle_once(&app).await?;
    ensure(subs.queries().is_empty(), || format!("a throttled provider was searched: {} queries", subs.queries().len()))?;
    throttle(Some(chrono::Utc::now() - chrono::Duration::seconds(1))).await.map_err(|e| e.to_string())?;
    subtitle_cycle_once(&app).await?;
    ensure(subs.queries().len() == 1, || format!("the provider was not used again after its throttle passed: {} queries", subs.queries().len()))
}

/// 0002: hearing-impaired subtitles are forced only when every searched
/// language is HI-only; otherwise the search is "don't prefer".
async fn baz_0002() -> Outcome {
    let flow = Flow::new().await;
    subtitle_title(&flow, "Invented Movie", "9011", "s1").await?;
    let (app, subs) = with_subtitles(&flow).await?;
    let pref = |code: &str, hi: bool| SubtitleLanguagePref { code: code.into(), hearing_impaired: hi, forced: false };
    let mut seen = 0;
    for (name, languages, forced_hi) in [
        ("every language HI-only", vec![pref("eng", true)], true),
        ("one language plain", vec![pref("eng", true), pref("fra", false)], false),
    ] {
        set_subtitle_languages(&app, &flow.user, languages).await?;
        subs.set_offers(Vec::new());
        subtitle_cycle_once(&app).await?;
        let queries = subs.queries();
        ensure(queries.len() > seen, || format!("{name}: no provider search ran"))?;
        // the case must reach the language the rule is about
        ensure(queries[seen..].iter().any(|q| q.languages == ["eng"]), || format!("{name}: no search for eng"))?;
        for q in &queries[seen..] {
            let want = Some(forced_hi);
            ensure(q.hearing_impaired == want, || {
                format!("{name}: query for {:?} asked hi={:?}, want {want:?}", q.languages, q.hearing_impaired)
            })?;
        }
        seen = queries.len();
    }
    Ok(())
}

/// 0003: an upgrade search needs a replacement that scores at least the
/// previous score + 2 (the previous score + 1 is passed on, and one more is added).
async fn baz_0003() -> Outcome {
    let flow = Flow::new().await;
    let title = subtitle_title(&flow, "Invented Movie", "9012", "u1").await?;
    let (app, subs) = with_subtitles(&flow).await?;
    subs.set_offers(vec![offer("first", 100, false, false)]);
    subtitle_cycle_once(&app).await?;
    let rows = subtitle_rows(&flow, &title).await?;
    ensure(rows.len() == 1 && rows[0].score == Some(100), || format!("setup: expected one row scored 100, got {rows:?}"))?;
    subs.set_offers(vec![offer("plus-one", 101, false, false)]);
    subtitle_cycle_once(&app).await?;
    let rows = subtitle_rows(&flow, &title).await?;
    ensure(rows.len() == 1 && rows[0].score == Some(100), || {
        format!("a replacement scoring previous + 1 was accepted: {rows:?}")
    })?;
    subs.set_offers(vec![offer("plus-two", 102, false, false)]);
    subtitle_cycle_once(&app).await?;
    let rows = subtitle_rows(&flow, &title).await?;
    ensure(rows.len() == 1 && rows[0].score == Some(102), || format!("a replacement scoring previous + 2 was not taken: {rows:?}"))
}

/// 0011: listed subtitles in a language that was not searched are skipped.
async fn baz_0011() -> Outcome {
    let flow = Flow::new().await;
    let title = subtitle_title(&flow, "Invented Movie", "9013", "l1").await?;
    let (app, subs) = with_subtitles(&flow).await?;
    subs.set_leaky(true);
    subs.set_offers(vec![offer_in("fra", "wrong-language", 119, false, false), offer("right-language", 100, false, false)]);
    subtitle_cycle_once(&app).await?;
    let rows = subtitle_rows(&flow, &title).await?;
    ensure(rows.len() == 1 && rows[0].language == "eng" && rows[0].provider_file_id.as_deref() == Some("right-language"), || {
        format!("expected the English offer only, got {rows:?}")
    })
}

/// 5025: Bazarr's `radarr/only_monitored` (captured): whether an unmonitored
/// movie gets subtitles from the scheduled search.
async fn baz_5025() -> Outcome {
    let captured: serde_json::Value = scryer_parity::corpus("corpus/captured/bazarr/config/settings.json");
    let only_monitored = captured["radarr"]["only_monitored"].as_bool().ok_or("radarr/only_monitored missing")?;
    let flow = Flow::new().await;
    let kept = subtitle_title(&flow, "Invented Movie", "9014", "m1").await?;
    let unmonitored = subtitle_title(&flow, "Invented Movie Two", "9015", "m2").await?;
    sqlx::query("UPDATE titles SET monitored = 0 WHERE id = ?")
        .bind(&unmonitored.id)
        .execute(&flow.ctx.db.pool)
        .await
        .map_err(|e| e.to_string())?;
    let (app, subs) = with_subtitles(&flow).await?;
    subs.set_offers(vec![offer("any", 100, false, false)]);
    subtitle_cycle_once(&app).await?;
    let monitored_rows = subtitle_rows(&flow, &kept).await?;
    ensure(monitored_rows.len() == 1, || format!("control: the monitored movie got {monitored_rows:?}"))?;
    let rows = subtitle_rows(&flow, &unmonitored).await?;
    ensure(rows.is_empty() == only_monitored, || {
        format!("only_monitored {only_monitored}: the unmonitored movie has {} subtitle rows", rows.len())
    })
}

/// Bazarr's captured `settings.json`.
fn bazarr_settings() -> serde_json::Value {
    scryer_parity::corpus("corpus/captured/bazarr/config/settings.json")
}

/// An episode offer over the 90 % minimum (raw maximum 360).
fn episode_offer(id: &str) -> scryer_application::subtitles::SubtitleMatch {
    scryer_application::subtitles::SubtitleMatch {
        score: 340,
        score_percent: 94,
        ..offer(id, 0, false, false)
    }
}

/// 5024: `sonarr/only_monitored`: whether the episode of an unmonitored series gets subtitles.
async fn baz_5024() -> Outcome {
    let only_monitored = bazarr_settings()["sonarr"]["only_monitored"]
        .as_bool()
        .ok_or("sonarr/only_monitored missing")?;
    for monitored in [true, false] {
        let flow = Flow::new().await;
        let (show, _) = seed_show_files(&flow, &[-30]).await?;
        sqlx::query("UPDATE titles SET monitored = ? WHERE id = ?")
            .bind(monitored)
            .bind(show)
            .execute(&flow.ctx.db.pool)
            .await
            .map_err(|e| e.to_string())?;
        let (app, subs) = with_subtitles(&flow).await?;
        subs.set_offers(vec![episode_offer("any")]);
        subtitle_cycle_once(&app).await?;
        let rows = SubtitleDownloadRepository::list_for_title(&flow.ctx.library_state, show)
            .await
            .map_err(|e| e.to_string())?;
        let want = usize::from(monitored || !only_monitored);
        ensure(rows.len() == want, || {
            format!(
                "only_monitored {only_monitored}, series monitored {monitored}: want {want} subtitle rows, got {rows:?}"
            )
        })?;
    }
    Ok(())
}

/// Subtitle providers of any type that offer nothing and note who was searched.
#[derive(Clone, Default)]
struct NamedSubs(Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>);

struct NamedSubsClient(NamedSubs, String);

#[async_trait::async_trait]
impl scryer_application::SubtitleProviderClient for NamedSubsClient {
    async fn search(
        &self,
        _query: &scryer_application::subtitles::SubtitleQuery,
    ) -> scryer_application::AppResult<Vec<scryer_application::subtitles::SubtitleMatch>> {
        self.0.0.lock().unwrap().insert(self.1.clone());
        Ok(Vec::new())
    }

    async fn download(
        &self,
        _: &str,
    ) -> scryer_application::AppResult<scryer_application::subtitles::SubtitleFile> {
        Err(scryer_application::AppError::Repository(
            "nothing was offered".into(),
        ))
    }

    async fn validate_connection(
        &self,
    ) -> scryer_application::AppResult<scryer_application::SubtitleProviderValidationResult> {
        Err(scryer_application::AppError::Repository(
            "not used by the flow checks".into(),
        ))
    }

    fn name(&self) -> &str {
        &self.1
    }
}

impl scryer_application::SubtitlePluginProvider for NamedSubs {
    fn client_for_config(
        &self,
        config: &SubtitleProviderConfig,
        _: &std::collections::HashMap<scryer_domain::PluginHostBindingId, String>,
    ) -> Option<Arc<dyn scryer_application::SubtitleProviderClient>> {
        Some(Arc::new(NamedSubsClient(
            self.clone(),
            config.provider_type.clone(),
        )))
    }

    fn available_provider_types(&self) -> Vec<String> {
        Vec::new()
    }

    fn supports_catalog_search_for_provider(&self, _: &str) -> bool {
        true
    }

    fn recommended_facets_for_provider(&self, _: &str) -> Vec<String> {
        vec!["movie".into()]
    }

    fn config_fields_for_provider(&self, _: &str) -> Vec<scryer_domain::ConfigFieldDef> {
        Vec::new()
    }

    fn plugin_name_for_provider(&self, provider_type: &str) -> Option<String> {
        Some(provider_type.into())
    }
}

/// 5004: `general/enabled_providers`: each of them is searched and no other, though one more is
/// configured and switched off.
async fn baz_5004() -> Outcome {
    let settings = bazarr_settings();
    let enabled: std::collections::BTreeSet<String> = settings["general"]["enabled_providers"]
        .as_array()
        .ok_or("general/enabled_providers missing")?
        .iter()
        .filter_map(|p| p.as_str().map(str::to_string))
        .collect();
    ensure(!enabled.is_empty(), || {
        "no provider is enabled in the capture".into()
    })?;
    let flow = Flow::new().await;
    subtitle_title(&flow, "Invented Movie", "9016", "p1").await?;
    let (app, _) = with_subtitles(&flow).await?;
    let configs = SubtitleProviderConfigStore::new(
        flow.ctx.db.datastore(),
        flow.ctx.db.encryption_key_state(),
    );
    // the harness's own provider is the one switched off
    let mut row = configs
        .list(None)
        .await
        .map_err(|e| e.to_string())?
        .pop()
        .ok_or("no provider row")?;
    configs
        .update(SubtitleProviderConfigUpdate {
            id: row.id.clone(),
            is_enabled: Some(false),
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    for name in &enabled {
        row = SubtitleProviderConfig {
            id: format!("flow-{name}"),
            name: name.clone(),
            provider_type: name.clone(),
            is_enabled: true,
            ..row
        };
        configs
            .create(row.clone())
            .await
            .map_err(|e| e.to_string())?;
    }
    let named = NamedSubs::default();
    let app = app.with_test_overrides(|b| b.with_subtitle_plugin_provider(Arc::new(named.clone())));
    subtitle_cycle_once(&app).await?;
    let searched = named.0.lock().unwrap().clone();
    ensure(searched == enabled, || {
        format!(
            "searched {} providers, {} are enabled",
            searched.len(),
            enabled.len()
        )
    })
}

/// 5026: `general/single_language` off: a saved subtitle's name carries the language, and a
/// subtitle on disk without one gets it from its text, so nothing more is searched for it.
async fn baz_5026() -> Outcome {
    let single = bazarr_settings()["general"]["single_language"]
        .as_bool()
        .ok_or("general/single_language missing")?;
    ensure(!single, || {
        "single-language mode is on: Scryer always names the language".into()
    })?;
    let flow = Flow::new().await;
    // the scan's metadata answer is this movie
    let title = flow.add_movie("Invented Movie", "9005").await;
    let video = import_into(&flow, &title, "n1").await?;
    let (app, subs) = with_subtitles(&flow).await?;
    subs.set_offers(vec![offer("named", 100, false, false)]);

    let bare = video.with_extension("srt");
    std::fs::write(
        &bare,
        "1\n00:00:01,000 --> 00:00:02,000\nThank you for coming with me tonight.\n\n2\n00:00:03,000 --> 00:00:04,000\nThis is the only way out, and we need to leave right now.\n",
    )
    .map_err(|e| e.to_string())?;
    mount_gateway_resolve(&flow, "movie").await;
    mount_gateway_movie_titles(&flow).await;
    app.scan_title_library(&flow.user, &title.id)
        .await
        .map_err(|e| format!("scan: {e}"))?;
    let rows = subtitle_rows(&flow, &title).await?;
    ensure(
        rows.len() == 1 && rows[0].language == "eng" && Path::new(&rows[0].file_path) == bare,
        || format!("the subtitle without a language code: want one English row, got {rows:?}"),
    )?;
    subtitle_cycle_once(&app).await?;
    ensure(subs.queries().is_empty(), || {
        "English was searched although the subtitle on disk is English".into()
    })?;

    std::fs::remove_file(&bare).map_err(|e| e.to_string())?;
    app.scan_title_library(&flow.user, &title.id)
        .await
        .map_err(|e| format!("rescan: {e}"))?;
    subtitle_cycle_once(&app).await?;
    let rows = subtitle_rows(&flow, &title).await?;
    let stem = video
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let code = match rows.as_slice() {
        [row] => Path::new(&row.file_path)
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix(&format!("{stem}.")))
            .and_then(|n| n.strip_suffix(".srt"))
            .and_then(scryer_application::subtitles::language::normalize_subtitle_language_code),
        _ => None,
    };
    ensure(code.as_deref() == Some("eng"), || {
        format!("the downloaded subtitle's name carries no English code: {rows:?}")
    })
}

/// A Plex notification client that keeps what it was sent.
#[derive(Clone, Default)]
struct PlexNotices(Arc<std::sync::Mutex<Vec<scryer_application::NotificationPayload>>>);

#[async_trait::async_trait]
impl scryer_application::NotificationClient for PlexNotices {
    async fn send_notification(
        &self,
        payload: &scryer_application::NotificationPayload,
    ) -> scryer_application::AppResult<()> {
        self.0.lock().unwrap().push(payload.clone());
        Ok(())
    }
}

impl scryer_application::NotificationPluginProvider for PlexNotices {
    fn client_for_channel(
        &self,
        config: &scryer_domain::NotificationChannelConfig,
    ) -> Option<Arc<dyn scryer_application::NotificationClient>> {
        (config.channel_type.as_str() == "plex").then(|| Arc::new(self.clone()) as _)
    }

    fn available_provider_types(&self) -> Vec<String> {
        vec!["plex".into()]
    }

    fn supported_events_for_provider(&self, _: &str) -> Vec<scryer_domain::NotificationEventType> {
        vec![scryer_domain::NotificationEventType::SubtitleDownloaded]
    }

    fn config_fields_for_provider(&self, _: &str) -> Vec<scryer_domain::ConfigFieldDef> {
        Vec::new()
    }

    fn plugin_name_for_provider(&self, _: &str) -> Option<String> {
        Some("Plex".into())
    }
}

/// BAZ-NOTIFY-5002: `plex/update_movie_library` and `update_series_library`: after a subtitle
/// download the Plex connection is told which file is new.
async fn baz_notify_5002() -> Outcome {
    use scryer_infrastructure_notifications::notifications::store::NotificationStore;
    let plex = bazarr_settings()["plex"].clone();
    for (key, movie) in [
        ("update_movie_library", true),
        ("update_series_library", false),
    ] {
        let refresh = plex[key].as_bool().ok_or("plex/update_*_library missing")?;
        let mut flow = Flow::new().await;
        // for its Plex connection only
        cleanup_app(&flow, &FakePlexServer::default(), &[]).await?;
        let title = if movie {
            subtitle_title(&flow, "Invented Movie", "9017", "r1")
                .await?
                .id
        } else {
            seed_show_files(&flow, &[-30]).await?.0.to_string()
        };
        let notices = PlexNotices::default();
        let store = Arc::new(NotificationStore::new(
            flow.ctx.db.datastore(),
            flow.ctx.db.encryption_key_state(),
        ));
        flow.app = flow.app.with_test_overrides(|b| {
            b.with_notification_store(store)
                .with_notification_provider(Arc::new(notices.clone()))
        });
        flow.app
            .create_notification_subscription_for_target(
                &flow.user,
                scryer_application::NotificationSubscriptionTargetCreate {
                    channel_id: None,
                    target_kind: Some("media_server_connection".into()),
                    target_id: Some(PLEX_CONN.into()),
                    event_type: scryer_domain::NotificationEventType::SubtitleDownloaded
                        .as_str()
                        .into(),
                    scope: "global".into(),
                    scope_id: None,
                    is_enabled: true,
                },
            )
            .await
            .map_err(|e| format!("subscription: {e}"))?;
        let (app, subs) = with_subtitles(&flow).await?;
        subs.set_offers(vec![if movie {
            offer("any", 100, false, false)
        } else {
            episode_offer("any")
        }]);
        let cancel = tokio_util::sync::CancellationToken::new();
        let dispatcher = tokio::spawn(scryer_application::start_notification_dispatcher(
            app.clone(),
            cancel.clone(),
        ));
        subtitle_cycle_once(&app).await?;
        let told = loop_until(|| async { !notices.0.lock().unwrap().is_empty() }).await;
        cancel.cancel();
        let _ = dispatcher.await;
        let rows = SubtitleDownloadRepository::list_for_title(&flow.ctx.library_state, &title)
            .await
            .map_err(|e| e.to_string())?;
        ensure(rows.len() == 1, || {
            format!("{key}: control: one subtitle row, got {rows:?}")
        })?;
        ensure(told == refresh, || {
            format!("{key} {refresh}: the Plex connection was told: {told}")
        })?;
        let paths: Vec<_> = notices
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|n| n.file.as_ref().and_then(|f| f.primary_path.clone()))
            .collect();
        ensure(paths == [Some(rows[0].file_path.clone())], || {
            format!(
                "{key}: told of {paths:?}, the new file is {}",
                rows[0].file_path
            )
        })?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subtitle_cycle() {
    let Some(mut suite) = Suite::open("scryer::parity_flow::subtitle_cycle") else { return };
    macro_rules! go {
        ($id:literal, $f:expr) => {
            if suite.wants($id) {
                match run($f).await {
                    Ok(()) => suite.record($id, true, ""),
                    Err(why) => {
                        eprintln!("{}: {why}", $id);
                        suite.record($id, false, why)
                    }
                }
            }
        };
    }
    go!("BAZ-SUBTITLES-0001", baz_0001());
    go!("BAZ-SUBTITLES-0002", baz_0002());
    go!("BAZ-SUBTITLES-0003", baz_0003());
    go!("BAZ-SUBTITLES-0011", baz_0011());
    go!("BAZ-SUBTITLES-5004", baz_5004());
    go!("BAZ-SUBTITLES-5024", baz_5024());
    go!("BAZ-SUBTITLES-5025", baz_5025());
    go!("BAZ-SUBTITLES-5026", baz_5026());
    go!("BAZ-NOTIFY-5002", baz_notify_5002());
    suite.finish();
}

// ---------------------------------------------------------------------------
// fork (P74): the direct metadata adapter (TMDB, TVDB, TVmaze over wiremock)
// under the real list sync and hydration. Plain tests, not parity checks; the
// fixtures are the adapter's own invented ones.
// ---------------------------------------------------------------------------

macro_rules! direct_fixture {
    ($path:literal) => {
        serde_json::from_str::<serde_json::Value>(include_str!(concat!(
            "../../scryer-infrastructure-metadata/src/direct/fixtures/",
            $path
        )))
        .expect($path)
    };
}

/// `DirectId::TvdbSeries(920001)` and `DirectId::TmdbMovie(910001)`, written out.
const INVENTED_SHOW_SMG_ID: i64 = 2199024175553;
const INVENTED_PICTURE_SMG_ID: i64 = 1099512537777;

/// Provider stand-ins; an unmatched request answers 404 (TVmaze: no extra aliases).
struct DirectMocks {
    tmdb: wiremock::MockServer,
    tvdb: wiremock::MockServer,
    tvmaze: wiremock::MockServer,
}

impl DirectMocks {
    async fn start() -> Self {
        Self {
            tmdb: wiremock::MockServer::start().await,
            tvdb: wiremock::MockServer::start().await,
            tvmaze: wiremock::MockServer::start().await,
        }
    }

    async fn flow(&self) -> Flow {
        use scryer_infrastructure_metadata::direct::{DirectConfig, DirectMetadataGateway, SeriesSource};
        let gateway = DirectMetadataGateway::new(DirectConfig::with_endpoints(
            &self.tmdb.uri(),
            &self.tvdb.uri(),
            &self.tvmaze.uri(),
            "test-tmdb-token",
            Some("test-tvdb-key"),
            SeriesSource::Tvdb,
        ));
        Flow::with_context(TestContext::new_with_metadata_gateway(Arc::new(gateway)).await).await
    }
}

/// The adapter's `mount_tvdb_invented_show` (crate-private there), copied:
/// login, artwork types, series 920001 extended and its official episode pages.
async fn mount_tvdb_invented_show(server: &wiremock::MockServer) {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, ResponseTemplate};
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"status": "success", "data": {"token": "test-tvdb-token"}}),
        ))
        .mount(server)
        .await;
    for (route, page, body) in [
        ("/artwork/types", None, direct_fixture!("tvdb/artwork_types.json")),
        ("/series/920001/extended", None, direct_fixture!("tvdb/series_920001_extended.json")),
        ("/series/920001/episodes/official", Some("0"), direct_fixture!("tvdb/episodes_920001_official_p0.json")),
        ("/series/920001/episodes/official", Some("1"), direct_fixture!("tvdb/episodes_920001_official_p1.json")),
        ("/series/920001/episodes/official/rus", Some("0"), direct_fixture!("tvdb/episodes_920001_official_rus.json")),
    ] {
        let mock = Mock::given(method("GET")).and(path(route));
        let mock = match page {
            Some(page) => mock.and(query_param("page", page)),
            None => mock,
        };
        mock.respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(server).await;
    }
}

/// "Invented Show" (TVDB 920001) synced from a watchlist, approved, then
/// hydrated once more for the current language. Returns its title id.
async fn direct_series_hydrated(mocks: &DirectMocks) -> (Flow, String) {
    use flow_fakes_support::plex::watchlist_item;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    let item = watchlist_item("series-1", "Invented Show", 2024, scryer_plugin_sdk::ListMediaKind::Series, &[("tvdb", "920001")]);
    let (flow, _, requests) =
        watchlist_sync_on(mocks.flow().await, MediaFacet::Series, "allepisodes", item, false, RouteOverrides::default())
            .await
            .expect("watchlist sync");
    assert!(
        requests.len() == 1 && requests[0].status == scryer_domain::MediaRequestStatus::Approved,
        "expected one approved request, got {requests:?}"
    );
    let title_id = requests[0].created_title_id.clone().expect("the request created no title");
    flow.app.hydrate_all_titles_for_current_language().await.expect("hydrate");
    (flow, title_id)
}

async fn title_and_episodes(flow: &Flow, title_id: &str) -> (Title, Vec<scryer_domain::Episode>) {
    use scryer_application::{ShowRepository, TitleRepository};
    let title = flow.ctx.titles.get_by_id(title_id).await.expect("title read").expect("title gone");
    let episodes = flow.ctx.shows.list_episodes_for_title(title_id).await.expect("episodes read");
    (title, episodes)
}

fn has_episode<'a>(episodes: &'a [scryer_domain::Episode], season: &str, number: &str) -> Option<&'a scryer_domain::Episode> {
    episodes
        .iter()
        .find(|e| e.season_number.as_deref() == Some(season) && e.episode_number.as_deref() == Some(number))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_metadata_watchlist_series_hydrates_episodes_and_aliases() {
    let mocks = DirectMocks::start().await;
    let (flow, title_id) = direct_series_hydrated(&mocks).await;
    let (title, episodes) = title_and_episodes(&flow, &title_id).await;

    assert!(
        title.external_ids.iter().any(|id| id.source == "smg" && id.value == INVENTED_SHOW_SMG_ID.to_string()),
        "no synthetic smg id: {:?}",
        title.external_ids
    );
    let pilot = has_episode(&episodes, "1", "1").expect("S01E01 missing");
    assert_eq!(pilot.air_date.as_deref(), Some("2024-01-10"));
    // the lower id of the two S01E01 rows wins
    assert_eq!(pilot.tvdb_id.as_deref(), Some("7000001"));
    assert!(has_episode(&episodes, "0", "1").is_some(), "S00E01 missing");
    // 7000050 has a null season: the adapter skips it
    assert!(
        !episodes.iter().any(|e| e.tvdb_id.as_deref() == Some("7000050")),
        "the null-season episode was stored"
    );
    assert!(
        title.tagged_aliases.iter().any(|a| a.name == "Выдуманное шоу" && a.language == "rus"),
        "tagged aliases: {:?}",
        title.tagged_aliases
    );
    let context = scryer_application::build_release_parse_context(&title, None, None, Some("series"));
    assert!(
        context.aliases.iter().any(|a| a.name == "Выдуманное шоу"),
        "parse context aliases: {:?}",
        context.aliases
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_metadata_watchlist_movie_resolves_and_requests() {
    use flow_fakes_support::plex::watchlist_item;
    use scryer_application::lists::ListMembershipRepository;
    use scryer_infrastructure_library::media::lists::ListStore;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let mocks = DirectMocks::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/910001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(direct_fixture!("tmdb/movie_910001.json")))
        .mount(&mocks.tmdb)
        .await;
    let item = watchlist_item("movie-1", "Invented Picture", 2001, scryer_plugin_sdk::ListMediaKind::Movie, &[("tmdb", "910001")]);
    let (flow, _, requests) =
        watchlist_sync_on(mocks.flow().await, MediaFacet::Movie, "monitored", item, true, RouteOverrides::default())
            .await
            .expect("watchlist sync");

    assert!(
        requests.len() == 1
            && requests[0].status == scryer_domain::MediaRequestStatus::Approved
            && requests[0].title == "Invented Picture",
        "expected one approved request for Invented Picture, got {:?}",
        requests.iter().map(|r| (&r.title, r.status)).collect::<Vec<_>>()
    );
    let store = ListStore::new(flow.ctx.db.datastore(), flow.ctx.db.encryption_key_state());
    let members = ListMembershipRepository::list_by_subscription(&store, "flow-watchlist").await.expect("memberships");
    assert_eq!(
        members.iter().map(|m| m.smg_title_id).collect::<Vec<_>>(),
        vec![Some(INVENTED_PICTURE_SMG_ID)]
    );
}

/// Every TVDB request answers 503 (the login token is already cached).
async fn mount_tvdb_outage(server: &wiremock::MockServer) {
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(503))
        .mount(server)
        .await;
}

/// TVDB is up (the whole show) and has renamed S01E01: the control that the snapshot sees a refresh.
async fn mount_tvdb_renamed_pilot(server: &wiremock::MockServer) {
    use wiremock::matchers::{method, path, query_param};
    let mut page = direct_fixture!("tvdb/episodes_920001_official_p0.json");
    page["data"]["episodes"][0]["name"] = serde_json::json!("Pilot Renamed");
    wiremock::Mock::given(method("GET"))
        .and(path("/series/920001/episodes/official"))
        .and(query_param("page", "0"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(page))
        .with_priority(1)
        .mount(server)
        .await;
    mount_tvdb_invented_show(server).await;
}

/// What a refresh could take away: every episode's name, air date and
/// monitoring, and the title's monitoring.
async fn outage_snapshot(flow: &Flow, title_id: &str) -> (bool, Vec<(Option<String>, Option<String>, Option<String>, Option<String>, bool)>) {
    let (title, episodes) = title_and_episodes(flow, title_id).await;
    let mut rows = episodes
        .into_iter()
        .map(|e| (e.season_number, e.episode_number, e.title, e.air_date, e.monitored))
        .collect::<Vec<_>>();
    rows.sort();
    (title.monitored, rows)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_metadata_outage_keeps_episodes_and_monitoring() {
    let mocks = DirectMocks::start().await;
    let (flow, title_id) = direct_series_hydrated(&mocks).await;
    let before = outage_snapshot(&flow, &title_id).await;
    assert!(!before.1.is_empty(), "no episodes before the outage");

    // A reset, not a scoped priority mock: wiremock 0.6.5 sorts its mock list by
    // priority on every request (mock_set.rs:63), so a MockGuard's index then names
    // another mock; its received_requests and its drop both miss the scoped one.
    mocks.tvdb.reset().await;
    mount_tvdb_outage(&mocks.tvdb).await; // red proof: mount_tvdb_renamed_pilot(&mocks.tvdb).await;
    let _ = flow.app.hydrate_all_titles_for_current_language().await; // Ok or Err: both are fine
    let reached = mocks.tvdb.received_requests().await.expect("request recording");
    assert!(
        reached.iter().any(|request| request.url.path() == "/series/920001/extended"),
        "the refresh never reached TVDB: {:?}",
        reached.iter().map(|request| request.url.path().to_string()).collect::<Vec<_>>()
    );
    assert_eq!(outage_snapshot(&flow, &title_id).await, before, "an outage changed the stored series");

    // control: the same refresh against a live TVDB does reach the store
    mocks.tvdb.reset().await;
    mount_tvdb_renamed_pilot(&mocks.tvdb).await;
    flow.app.hydrate_all_titles_for_current_language().await.expect("hydrate after the outage");
    let after = outage_snapshot(&flow, &title_id).await;
    assert!(
        after.1.iter().any(|row| row.2.as_deref() == Some("Pilot Renamed")),
        "the control refresh did not rename S01E01: {:?}",
        after.1
    );
}
