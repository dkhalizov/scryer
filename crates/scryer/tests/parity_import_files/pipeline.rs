//! Parity net, import area, suites `son_import_pipeline` and
//! `rad_import_pipeline` (P115): what one completed download does to a library,
//! through the whole import (`import_completed_download` ->
//! `import_series_download`, import/workflow/series.rs, or
//! `import_movie_download`, series_movie.rs), with real files, real rows and
//! the captured recycle bin setting (off).
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | an approved decision for episode n | a download file named S01E{n} of a series with that episode; every file is in ONE download, with no grab record, so its own name decides its episode |
//! | `same_local_episode_as`, two decisions for one episode | two files of that episode in the download |
//! | decision `size` 1 GiB / 80 MiB | 60 MiB / 52 MiB (both above the sample size) |
//! | `special_title_parse_maps_both_to` S0E100 | the catalog's special 100 has the title the release name carries; `accepted` = the file is imported as that special |
//! | `naming_requires_episode_title` | the series file template uses `{episode_title}`; with the template left at its default the same file imports |
//! | episode `title`, `air_date_offset_hours` | the catalog episode's title, and its air date: the day of that moment (Scryer keeps no time) |
//! | EpisodeTitle `accepted: false` | the file is held as `episode_title_pending`, which the queue retries |
//! | `result_count` | artifact rows: `ImportResult` is one per download, the rows are per file |
//! | `imported_count`, `imported` | artifact rows with result `imported` |
//! | `UpgradeEpisodeFile` over episodes 1 and 2 with files of their own | an S01E01E02 file is imported over the imported S01E01 and S01E02 files |
//! | `RecycleBin.DeleteFile: n` | how many of the replaced files left the disk |
//! | `old_files_count` | replaced files that lost their row and have an `UpgradeCleanup` event |
//! | profile `allowed: all` | the built-in 1080p profile plus 480P and unknown qualities |
//! | a decision with `rejection`, `rejected` (series) | a file of an episode the catalog does not have |
//! | the same for a movie | a file that is not a video, smaller than the good one |
//! | a folder whose only file is a .rar, `result: Rejected` | the same folder, and an app without an archive extractor. `Rejected` = not imported; `result_count`, `results` = import records of the download |
//! | `MediaFileService.Add`, `files_recorded`, `imported` (movie) | media file rows of the title |
//! | import mode Auto without a download client item: `UpgradeEpisodeFile(copyOnly: false)` n, `copy_only: false` | the configured mode is Move, as in import_orchestration.rs, and the download is usenet, so no seeding holds the file: files that left the download for the library |
//! | `EpisodeImportedEvent`, `movie_file_imported_events` | `ImportCompleted` events of the title |
//! | `SceneName`, `recorded_scene_name` | the release name the client reports, and `scene_name` of the media file row |
//! | MatchesFolder: folder and file of `path` | the release name and the file name |
//! | MatchesGrab without a grab (`grabbed_release_episode_ids`, `grabbed_movie_ids` null) | no submission; a movie download carries no title id either. The reference's S01E05 file under an S01E01 folder is its folder check's business, so the file is S01E01 |
//! | MatchesGrab `grabbed_movie_ids` [1] | the download has a grab submission for the movie and says nothing else about it |
//! | `grabbed_movie_ids` [2], `movie_id` 1 | the submission is for another movie, and the operator picks movie 1: only a choice by hand can disagree with a grab |
//!
//! Ignored: `results` 4 of RAD-IMPORT-0178 (a movie import looks at the largest
//! file only, as in RAD-IMPORT-0183); the `copyOnly` word in the call name of
//! SON-IMPORT-0150, which is about the scene name (0134 compares the move).
// fork (P115)

use std::path::Path;
use std::sync::Arc;

use scryer_application::testing::AppUseCaseTestExt;
use scryer_application::{
    AppUseCase, ClientJobLocator, DownloadSubmission, DownloadSubmissionPurpose,
    DownloadSubmissionRepository, IMPORT_MODE_KEY, ImportArtifact, ImportArtifactRepository,
    ImportRepository, MediaFileRepository, RECYCLE_BIN_ENABLED_KEY, RENAME_TEMPLATE_SERIES_GLOBAL_KEY, SETTINGS_SCOPE_MEDIA, SETTINGS_SCOPE_SYSTEM,
    SaveQualityProfileSettings, SettingsRepository, ShowRepository, SubmissionScope,
    TitleMediaFile,
    import_completed_download,
};
use scryer_domain::{
    Collection, CollectionType, CompletedDownload, DomainEventFilter, DomainEventPayload,
    DomainEventType, Episode, EpisodeType, Id, ImportDecision, ImportResult, ImportSkipReason,
    LibraryPermission, LibraryPermissionMask, MediaFacet, MediaFileDeletedReason, Title, User,
};
use scryer_infrastructure_sql::types::SettingDefinitionSeed;
use scryer_infrastructure_workflow::workflow::{
    file_importer::FsFileImporter,
    stores::{DownloadSubmissionStore, ImportStore},
};
use scryer_parity::Suite;
use serde_json::{Value, json};

use crate::common::TestContext;

const APPROVED: &str =
    "corpus/reference/sonarr/import/MediaFiles.EpisodeImport.ImportApprovedEpisodesFixture.json";
const FOLDER: &str =
    "corpus/reference/sonarr/import/MediaFiles.EpisodeImport.Specifications.MatchesFolderSpecificationFixture.json";
const EPISODE_TITLE: &str =
    "corpus/reference/sonarr/import/MediaFiles.EpisodeImport.Specifications.EpisodeTitleSpecificationFixture.json";
const UPGRADE: &str =
    "corpus/reference/sonarr/import/MediaFiles.UpgradeMediaFileServiceFixture.json";
const GRAB: &str =
    "corpus/reference/sonarr/import/MediaFiles.EpisodeImport.Specifications.MatchesGrabSpecificationFixture.json";
const DROP_FOLDER: &str =
    "corpus/reference/sonarr/import/MediaFiles.DownloadedEpisodesImportServiceFixture.json";
const RAD_APPROVED: &str = "corpus/reference/radarr/import/import_approved.json";
const RAD_SPECS: &str = "corpus/reference/radarr/import/specifications.json";
const RAD_DROP_FOLDER: &str = "corpus/reference/radarr/import/downloaded_import.json";

/// The arrs' "Move": what their Auto mode is without a download client item.
const MOVE_FILES: (&str, &str, &str) = (SETTINGS_SCOPE_SYSTEM, IMPORT_MODE_KEY, "\"move\"");

/// Length of the committed clips; the seeded episodes say the same.
const CLIP_SECONDS: i64 = 20;
const MIB: u64 = 1024 * 1024;
/// Above the size a series sample may have.
const FULL_SIZE: u64 = 52 * MIB;

/// The height of a file that is no video.
const BROKEN: u32 = 0;

/// One file of a download: name, height of the clip, padded size.
type Source<'a> = (&'a str, u32, u64);

/// One title and an empty library root. A series has season 1 and the specials
/// in the catalog.
struct Show {
    ctx: TestContext,
    app: AppUseCase,
    user: User,
    title: Title,
    season: Collection,
    specials: Collection,
    _root: tempfile::TempDir,
}

impl Show {
    async fn new(name: &str, settings: &[(&str, &str, &str)]) -> Self {
        Self::of(MediaFacet::Series, name, settings).await
    }

    async fn movie(settings: &[(&str, &str, &str)]) -> Self {
        Self::of(MediaFacet::Movie, "Movie Title", settings).await
    }

    async fn of(facet: MediaFacet, name: &str, settings: &[(&str, &str, &str)]) -> Self {
        let ctx = TestContext::new().await;
        let seed = |scope: &str, key: &str, data_type: &str, default: &str| SettingDefinitionSeed {
            category: "media".into(),
            scope: scope.into(),
            key_name: key.into(),
            data_type: data_type.into(),
            default_value_json: default.into(),
            is_sensitive: false,
            validation_json: None,
        };
        ctx.settings_store
            .batch_ensure_setting_definitions(vec![
                seed(SETTINGS_SCOPE_SYSTEM, "quality.profiles", "json", "[]"),
                seed(SETTINGS_SCOPE_SYSTEM, "quality.profile_id", "string", "\"1080p\""),
                seed(SETTINGS_SCOPE_SYSTEM, IMPORT_MODE_KEY, "string", "\"hardlink_or_copy\""),
                seed(
                    SETTINGS_SCOPE_SYSTEM,
                    RENAME_TEMPLATE_SERIES_GLOBAL_KEY,
                    "string",
                    "\"{title} - S{season:2}E{episode:2} - {quality}.{ext}\"",
                ),
                seed(SETTINGS_SCOPE_MEDIA, RECYCLE_BIN_ENABLED_KEY, "boolean", "true"),
            ])
            .await
            .expect("setting definitions");
        for (scope, key, value) in
            [(SETTINGS_SCOPE_MEDIA, RECYCLE_BIN_ENABLED_KEY, "false")].iter().chain(settings)
        {
            ctx.settings_store
                .upsert_setting_json(*scope, *key, None, (*value).into(), "parity_import_files", None)
                .await
                .expect("setting");
        }
        let user = ctx.app.find_or_create_default_user().await.expect("user");
        let mut profile = scryer_application::builtin_default_quality_profile();
        profile.criteria.quality_tiers.push("480P".to_string());
        profile.criteria.allow_unknown_quality = true;
        ctx.app
            .save_quality_profile_settings(
                &user,
                SaveQualityProfileSettings {
                    profiles: vec![profile],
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
        let app = ctx.app.with_test_overrides(|builder| {
            builder
                .with_imports(Arc::new(ImportStore::new(ctx.db.datastore())))
                .with_file_importer(Arc::new(FsFileImporter::new()))
                .with_media_files(Arc::new(ctx.media_files.clone()))
                .with_acquisition_scope_states(Arc::new(ctx.library_state.clone()))
        });
        let root = tempfile::tempdir().expect("library root");
        let title = crate::seed_title(&ctx, facet, name, root.path()).await;
        let collection = |index: &str, collection_type: CollectionType| Collection {
            id: Id::new().0,
            title_id: title.id.clone(),
            collection_type,
            collection_index: index.to_string(),
            label: None,
            ordered_path: None,
            narrative_order: None,
            first_episode_number: Some("1".to_string()),
            last_episode_number: None,
            monitored: true,
            created_at: chrono::Utc::now(),
        };
        let season = collection("1", CollectionType::Season);
        let specials = collection("0", CollectionType::Specials);
        for collection in [&season, &specials] {
            if title.facet == MediaFacet::Movie {
                break;
            }
            ctx.shows.create_collection(collection.clone()).await.expect("create collection");
        }
        Self { ctx, app, user, title, season, specials, _root: root }
    }

    async fn episode(&self, number: u32) -> Episode {
        self.episode_in(&self.season, number, Some(&format!("Title{number}")), None).await
    }

    async fn episode_in(
        &self,
        season: &Collection,
        number: u32,
        name: Option<&str>,
        aired: Option<&str>,
    ) -> Episode {
        self.episode_lasting(season, number, name, aired, CLIP_SECONDS).await
    }

    async fn episode_lasting(
        &self,
        season: &Collection,
        number: u32,
        name: Option<&str>,
        aired: Option<&str>,
        seconds: i64,
    ) -> Episode {
        let episode = Episode {
            id: Id::new().0,
            title_id: self.title.id.clone(),
            collection_id: Some(season.id.clone()),
            episode_type: EpisodeType::Standard,
            episode_number: Some(number.to_string()),
            season_number: Some(season.collection_index.clone()),
            episode_label: None,
            title: name.map(str::to_string),
            air_date: aired.map(str::to_string),
            duration_seconds: Some(seconds),
            has_multi_audio: false,
            has_subtitle: false,
            is_filler: false,
            is_recap: false,
            absolute_number: None,
            contiguous_absolute_number: None,
            overview: None,
            tvdb_id: None,
            tmdb_id: None,
            image_url: None,
            monitored: true,
            created_at: chrono::Utc::now(),
        };
        self.ctx.shows.create_episode(episode.clone()).await.expect("create episode");
        episode
    }

    /// Imports one finished usenet download holding `files`. `release_name` is
    /// what the client calls the release; `None` leaves only the file names.
    async fn import(&self, item: &str, release_name: Option<&str>, files: &[Source<'_>]) -> Download {
        let folder = download_folder(files);
        self.finish(&self.completed(item, release_name, folder.path())).await
    }

    /// A finished usenet download, stamped with the title as a grab stamps it.
    fn completed(&self, item: &str, release_name: Option<&str>, folder: &Path) -> CompletedDownload {
        CompletedDownload {
            subtitle_paths: Vec::new(),
            client_type: "nzbget".to_string(),
            client_id: "parity-client".to_string(),
            download_client_item_id: item.to_string(),
            download_id: None,
            name: format!("download-{item}"),
            release_name: release_name.map(str::to_string),
            dest_dir: folder.to_string_lossy().into_owned(),
            category: None,
            size_bytes: None,
            completed_at: None,
            parameters: vec![
                ("*scryer_title_id".to_string(), self.title.id.clone()),
                ("*scryer_facet".to_string(), self.title.facet.as_str().to_string()),
            ],
            posted_file_names: Vec::new(),
        }
    }

    async fn finish(&self, completed: &CompletedDownload) -> Download {
        let result = import_completed_download(&self.app, &self.user, completed)
            .await
            .expect("the import returns a result");
        let artifacts = ImportStore::new(self.ctx.db.datastore())
            .list_by_source_identity(&locator(completed))
            .await
            .expect("list artifacts");
        Download { result, artifacts }
    }

    /// Records that Scryer grabbed `release` for this title as `completed`.
    async fn grabbed_as(
        &self,
        completed: &CompletedDownload,
        title: &Title,
        release: &str,
        scope: SubmissionScope,
    ) {
        DownloadSubmissionStore::new(self.ctx.db.datastore())
            .record_submission(DownloadSubmission {
                download_id: scryer_domain::download_identity::DownloadId::new(),
                title_id: title.id.clone(),
                facet: title.facet.as_str().to_string(),
                download_client_id: Some(completed.client_id.clone()),
                download_client_type: completed.client_type.clone(),
                download_client_item_id: completed.download_client_item_id.clone(),
                source_hint: None,
                source_provider_id: None,
                source_provider_name: None,
                source_kind: None,
                source_title: Some(release.to_string()),
                info_hash: None,
                release_size_bytes: None,
                request_signature: None,
                purpose: DownloadSubmissionPurpose::Standard,
                scope,
                release_listing_json: None,
            })
            .await
            .expect("record grab submission");
    }

    /// `ImportCompleted` events of the title: how many files each one counts.
    async fn import_events(&self) -> Vec<i32> {
        self.app
            .list_domain_events(
                &crate::history_reader(&self.user),
                &DomainEventFilter {
                    event_types: Some(vec![DomainEventType::ImportCompleted]),
                    title_id: Some(self.title.id.clone()),
                    after_sequence: Some(0),
                    limit: 50,
                    ..DomainEventFilter::default()
                },
            )
            .await
            .expect("list events")
            .into_iter()
            .filter_map(|event| match event.payload {
                DomainEventPayload::ImportCompleted(data) => Some(data.imported_count),
                _ => None,
            })
            .collect()
    }

    /// The library's files, one per file even when it covers two episodes.
    async fn library_files(&self) -> Vec<TitleMediaFile> {
        let mut files = self
            .ctx
            .media_files
            .list_media_files_for_title(&self.title.id)
            .await
            .expect("list media files");
        files.sort_by(|a, b| a.id.cmp(&b.id));
        files.dedup_by(|a, b| a.id == b.id);
        files
    }
}

struct Download {
    result: ImportResult,
    artifacts: Vec<ImportArtifact>,
}

impl Download {
    /// The names of the files that were imported.
    fn imported(&self) -> Vec<&str> {
        self.artifacts
            .iter()
            .filter(|artifact| artifact.result == "imported")
            .map(|artifact| artifact.normalized_file_name.as_str())
            .collect()
    }
}

/// A download folder holding `files`.
fn download_folder(files: &[Source<'_>]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("download folder");
    for (name, height, size) in files {
        let path = folder.path().join(name);
        if *height == BROKEN {
            std::fs::write(&path, b"not a video").expect("write broken file");
        } else {
            std::fs::copy(clip(*height), &path).expect("copy clip");
        }
        // The sparse tail only changes the size; the clip still probes.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_len(*size))
            .expect("pad clip");
    }
    folder
}

fn locator(completed: &CompletedDownload) -> ClientJobLocator {
    ClientJobLocator::for_import_artifact(
        Some(&completed.client_id),
        &completed.client_type,
        &completed.download_client_item_id,
    )
}

fn clip(height: u32) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../tests/fixtures/import/h264_{height}p_aac_{CLIP_SECONDS}s.mkv"))
}

fn episode_file(number: u32) -> String {
    format!("Series.Title.S01E{number:02}.720p.WEB-DL.H264.mkv")
}

/// Sorts after `episode_file(1)`.
const SECOND_FILE_OF_EPISODE_1: &str = "Series.Title.S01E01.720p.WEB-DL.H264.second.mkv";

/// SON-IMPORT-0133: five episodes, one of them twice.
async fn five_episodes_one_twice() -> Value {
    let show = Show::new("Series Title", &[]).await;
    let names: Vec<String> = (1..=5).map(episode_file).collect();
    for number in 1..=5 {
        show.episode(number).await;
    }
    let mut files: Vec<Source<'_>> =
        names.iter().map(|name| (name.as_str(), 720, FULL_SIZE)).collect();
    files.push((SECOND_FILE_OF_EPISODE_1, 720, FULL_SIZE + MIB));
    let download = show.import("five-one-twice", None, &files).await;
    assert_eq!(show.library_files().await.len(), 5, "{:?}", download.result);
    json!({"imported_count": download.imported().len()})
}

/// SON-IMPORT-0137: a large and a small file of one episode. The answer may not
/// depend on which name comes first.
async fn large_and_small_file_of_one_episode() -> Value {
    let first = episode_file(1);
    let mut seen = Vec::new();
    for (large, small) in
        [(first.as_str(), SECOND_FILE_OF_EPISODE_1), (SECOND_FILE_OF_EPISODE_1, first.as_str())]
    {
        let show = Show::new("Series Title", &[]).await;
        show.episode(1).await;
        let download = show
            .import("large-and-small", None, &[(large, 720, 60 * MIB), (small, 720, FULL_SIZE)])
            .await;
        assert_eq!(download.result.decision, ImportDecision::Imported, "{:?}", download.result);
        let imported: Vec<&str> = download
            .imported()
            .into_iter()
            .map(|name| if name.eq_ignore_ascii_case(large) { "file" } else { "sample" })
            .collect();
        let kept = show.library_files().await;
        assert_eq!(kept.len(), 1, "{kept:#?}");
        assert_eq!(kept[0].size_bytes as u64, 60 * MIB, "the large file is in the library");
        seen.push(json!({"result_count": download.artifacts.len(), "imported": imported}));
    }
    assert_eq!(seen[0], seen[1], "file name order must not matter");
    seen.remove(0)
}

/// Two files of one episode, the worse one larger. The corpus case only has
/// sizes; the reference sorts by quality first.
#[tokio::test]
async fn the_better_quality_wins_over_the_larger_file_of_one_episode() {
    const BETTER: &str = "Series.Title.S01E01.1080p.WEB-DL.H264.mkv";
    let larger = episode_file(1);
    // A release name covers both files, so it does not say which one is better.
    for release in [None, Some("Series.Title.S01E01.1080p.WEB-DL.H264-GRP")] {
        let show = Show::new("Series Title", &[]).await;
        show.episode(1).await;
        let files = [(larger.as_str(), 720, 60 * MIB), (BETTER, 1080, FULL_SIZE)];
        let download = show.import("better-and-larger", release, &files).await;
        assert_eq!(download.result.decision, ImportDecision::Imported, "{:?}", download.result);
        let results: Vec<(&str, Option<&str>)> = download
            .artifacts
            .iter()
            .map(|artifact| (artifact.result.as_str(), artifact.reason_code.as_deref()))
            .collect();
        assert!(results.contains(&("ignored", Some("duplicate_episode_in_download"))), "{results:?}");
        assert!(
            matches!(download.imported()[..], [name] if name.eq_ignore_ascii_case(BETTER)),
            "{results:?}"
        );
        let kept = show.library_files().await;
        assert_eq!(kept.len(), 1, "{kept:#?}");
        assert_eq!(kept[0].size_bytes as u64, FULL_SIZE, "the 1080p file is in the library");
    }
}

/// Upstream a8739f22f (P112): files that run 1.8 times the episode they name, of
/// a season with six episodes. A pack of fewer videos may carry two episodes in
/// each, so it is held; a file on its own keeps the wide runtime band.
#[tokio::test]
async fn a_short_packs_file_that_runs_like_two_episodes_is_held() {
    let names: Vec<String> = (1..=3).map(episode_file).collect();
    let [one, two, three] = [&names[0], &names[1], &names[2]].map(String::as_str);
    // label, grabbed as a season pack, files, imported, held
    let cases: [(&str, bool, &[&str], usize, usize); 4] = [
        ("single", false, &[one], 1, 0),
        ("one-episode-twice", false, &[one, SECOND_FILE_OF_EPISODE_1], 1, 0),
        ("several-episodes", false, &[one, two, three], 0, 3),
        ("grabbed-pack", true, &[one], 0, 1),
    ];
    for (label, grabbed_pack, files, imported, held) in cases {
        let show = Show::new("Series Title", &[]).await;
        for number in 1..=6 {
            let name = format!("Title{number}");
            show.episode_lasting(&show.season, number, Some(&name), None, CLIP_SECONDS * 5 / 9).await;
        }
        let files: Vec<Source<'_>> = files.iter().map(|name| (*name, 720, FULL_SIZE)).collect();
        let folder = download_folder(&files);
        let completed = show.completed(label, None, folder.path());
        if grabbed_pack {
            let scope = SubmissionScope::Collection { collection_id: show.season.id.clone() };
            let release = "Series.Title.S01.720p.WEB-DL.H264-GRP";
            show.grabbed_as(&completed, &show.title, release, scope).await;
        }
        let download = show.finish(&completed).await;
        let held_for_runtime = download
            .artifacts
            .iter()
            .filter(|artifact| {
                artifact.result == "rejected"
                    && artifact.reason_code.as_deref() == Some("runtime_out_of_band")
            })
            .count();
        assert_eq!(
            (download.imported().len(), held_for_runtime),
            (imported, held),
            "{label}: {:?}",
            download.result
        );
        assert_eq!(show.library_files().await.len(), imported, "{label}");
    }
}

/// SON-IMPORT-0200: a file numbered E00 that names a special by its title.
/// Without that special it is held, so the import really looks it up.
async fn special_named_by_title(case: &Value) -> Value {
    let given = &case["input"]["given"];
    let text = |value: &Value| value.as_str().expect("text").to_string();
    let (series, release, file) = (
        text(&given["series"]["title"]),
        text(&given["folder_title"]),
        text(&given["file_title"]),
    );
    let files: [Source<'_>; 1] = [(&file, 1080, FULL_SIZE)];

    let unknown = Show::new(&series, &[]).await;
    unknown.episode(1).await;
    let held = unknown.import("unknown-special", Some(&release), &files).await;
    assert!(held.imported().is_empty(), "no special to import: {:?}", held.result);

    let show = Show::new(&series, &[]).await;
    show.episode(1).await;
    let special = show.episode_in(&show.specials, 100, Some(&series), None).await;
    let download = show.import("special", Some(&release), &files).await;
    let filed_as_special = show
        .library_files()
        .await
        .iter()
        .any(|file| file.episode_id.as_deref() == Some(special.id.as_str()));
    json!({"accepted": download.imported().len() == 1 && filed_as_special})
}

/// SON-IMPORT-0163, 0164, 0166: an episode without a title.
async fn untitled_episode(case: &Value) -> Value {
    let given = &case["input"]["given"];
    assert_eq!(given["naming_requires_episode_title"], true);
    let episode = &given["episodes"][0];
    let offset = episode["air_date_offset_hours"].as_i64().expect("air date offset");
    let aired = (chrono::Utc::now() + chrono::Duration::hours(offset)).format("%Y-%m-%d").to_string();
    let file = episode_file(1);
    let titled_template = (
        SETTINGS_SCOPE_SYSTEM,
        RENAME_TEMPLATE_SERIES_GLOBAL_KEY,
        "\"{title} - S{season:2}E{episode:2} - {episode_title} - {quality}.{ext}\"",
    );
    let mut accepted = Vec::new();
    for settings in [&[titled_template][..], &[]] {
        let show = Show::new("Series Title", settings).await;
        show.episode_in(&show.season, 1, episode["title"].as_str(), Some(&aired)).await;
        let download = show.import("untitled", None, &[(&file, 720, FULL_SIZE)]).await;
        let imported = download.imported().len() == 1;
        assert_eq!(
            download.result.skip_reason == Some(ImportSkipReason::EpisodeTitlePending),
            !imported,
            "a held file waits for its title: {:?}",
            download.result
        );
        accepted.push(imported);
    }
    assert!(accepted[1], "a file name without the title needs no title");
    json!({"accepted": accepted[0]})
}

/// SON-IMPORT-0251, 0256: a two-episode file replaces the files of both episodes.
async fn two_episode_upgrade() -> Value {
    let show = Show::new("Series Title", &[]).await;
    show.episode(1).await;
    show.episode(2).await;
    for (item, name) in [
        ("single-1", "Series.Title.S01E01.720p.WEB-DL.H264.mkv"),
        ("single-2", "Series.Title.S01E02.720p.WEB-DL.H264.mkv"),
    ] {
        let single = show.import(item, None, &[(name, 720, FULL_SIZE)]).await;
        assert_eq!(single.result.decision, ImportDecision::Imported, "{:?}", single.result);
    }
    let old = show.library_files().await;
    assert_eq!(old.len(), 2, "one file per episode: {old:#?}");
    assert!(old.iter().all(|file| Path::new(&file.file_path).exists()), "{old:#?}");

    let upgrade = show
        .import(
            "double",
            Some("Series.Title.S01E01E02.1080p.WEB-DL.H264-GRP"),
            &[("Series.Title.S01E01E02.1080p.WEB-DL.H264.mkv", 1080, FULL_SIZE)],
        )
        .await;
    assert_eq!(upgrade.result.decision, ImportDecision::Imported, "{:?}", upgrade.result);

    let events = crate::file_events(&show.app, &show.user, &show.title.id).await;
    let mut old_files = 0;
    for file in &old {
        let cleaned = events
            .iter()
            .filter(|(id, reason)| {
                *id == file.id && *reason == MediaFileDeletedReason::UpgradeCleanup
            })
            .count();
        if cleaned == 1 && !crate::row_exists(&show.ctx, &file.id).await {
            old_files += 1;
        }
    }
    json!({
        "calls": {"RecycleBin.DeleteFile": old.iter().filter(|file| !Path::new(&file.file_path).exists()).count()},
        "old_files_count": old_files,
    })
}

/// SON-IMPORT-0130, 0131, 0132: `(approved, refused)` files in one download.
/// The episodes of the refused files are not in the catalog.
async fn approved_and_refused(case: &Value) -> Value {
    let count = |refused: bool| -> u32 {
        case["input"]["given"]["decisions"]
            .as_array()
            .expect("decisions")
            .iter()
            .filter(|decision| decision.get("rejection").is_some() == refused)
            .map(|decision| decision["count"].as_u64().expect("count") as u32)
            .sum()
    };
    let (approved, refused) = (count(false), count(true));
    let show = Show::new("Series Title", &[]).await;
    // One more than the download holds, so a refused file never lands in it.
    for number in 1..=approved + 1 {
        show.episode(number).await;
    }
    let names: Vec<String> =
        (1..=approved).chain(11..11 + refused).map(episode_file).collect();
    let files: Vec<Source<'_>> =
        names.iter().map(|name| (name.as_str(), 720, FULL_SIZE)).collect();
    let download = show.import("approved-and-refused", None, &files).await;
    let recorded = show.library_files().await.len();
    assert_eq!(recorded, download.imported().len(), "{:?}", download.result);
    json!({
        "result_count": download.artifacts.len(),
        "imported_count": download.imported().len(),
        "calls": {"MediaFileService.Add": recorded},
    })
}

/// How many files left the download for the library, with the mode the arrs'
/// Auto is here (Move).
async fn moved_files(show: &Show, file: &str, height: u32) -> usize {
    let folder = download_folder(&[(file, height, FULL_SIZE)]);
    show.finish(&show.completed("moved", None, folder.path())).await;
    let placed = show
        .library_files()
        .await
        .iter()
        .filter(|file| Path::new(&file.file_path).exists())
        .count();
    placed.saturating_sub(usize::from(folder.path().join(file).exists()))
}

/// SON-IMPORT-0135, 0258: a first file of an episode.
async fn first_file_of_an_episode() -> (Vec<i32>, usize) {
    let show = Show::new("Series Title", &[]).await;
    show.episode(1).await;
    let download = show.import("first", None, &[(&episode_file(1), 720, FULL_SIZE)]).await;
    assert_eq!(download.result.decision, ImportDecision::Imported, "{:?}", download.result);
    let deleted = crate::file_events(&show.app, &show.user, &show.title.id).await.len();
    (show.import_events().await, deleted)
}

/// Whether the only file of a release imports as S01E01.
async fn sole_file_imports(release: &str, file: &str) -> bool {
    let show = Show::new("Series Title", &[]).await;
    let first = show.episode(1).await;
    show.episode(2).await;
    let download = show.import("sole", Some(release), &[(file, 720, FULL_SIZE)]).await;
    let filed: Vec<Option<String>> =
        show.library_files().await.into_iter().map(|file| file.episode_id).collect();
    download.imported().len() == 1 && filed == [Some(first.id)]
}

/// The scene name recorded for the only file of `release`.
async fn recorded_scene_name(show: &Show, release: &str, file: &str) -> Value {
    let download = show.import("scene", Some(release), &[(file, 720, FULL_SIZE)]).await;
    let files = show.library_files().await;
    assert_eq!(files.len(), 1, "{:?}", download.result);
    json!(files[0].scene_name)
}

/// SON-IMPORT-0046, RAD-IMPORT-0045: a folder with nothing but an archive, and
/// no plugin to extract it.
async fn only_an_archive(show: &Show, archive: &str) -> Value {
    let folder = tempfile::tempdir().expect("download folder");
    std::fs::write(folder.path().join(archive), b"Rar!\x1a\x07\x00").expect("write archive");
    let completed = show.completed("archive", None, folder.path());
    let download = show.finish(&completed).await;
    let records = ImportStore::new(show.ctx.db.datastore())
        .list_imports_for_identities(&[locator(&completed)])
        .await
        .expect("list imports");
    let imported = download.result.decision == ImportDecision::Imported
        || !show.library_files().await.is_empty();
    let result = if imported { "Imported" } else { "Rejected" };
    json!({
        "result_count": records.len(),
        "results": records.iter().map(|_| json!({"result": result})).collect::<Vec<_>>(),
        "result": result,
    })
}

/// `/C/Test/Unsorted/<release>/<file>` -> (release, file).
fn release_and_file(case: &Value) -> (String, String) {
    let path = Path::new(case["input"]["given"]["path"].as_str().expect("path"));
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_string();
    (name(path.parent().expect("folder")), name(path))
}

const MOVIE_RELEASE: &str = "Movie.Title.2019.1080p.WEB-DL.H264-GRP";

/// RAD-IMPORT-0176, 0178: broken files, with or without a good, larger one.
async fn movie_beside_broken_files(good: bool) -> Value {
    let show = Show::movie(&[]).await;
    let name = format!("{MOVIE_RELEASE}.mkv");
    let mut files = vec![
        ("broken-one.mkv", BROKEN, 50 * MIB),
        ("broken-two.mkv", BROKEN, 51 * MIB),
        ("broken-three.mkv", BROKEN, 49 * MIB),
    ];
    if good {
        files.push((&name, 1080, 60 * MIB));
    }
    let download = show.import("beside-broken", Some(MOVIE_RELEASE), &files).await;
    let recorded = show.library_files().await;
    assert_eq!(download.result.decision == ImportDecision::Imported, good, "{:?}", download.result);
    assert!(recorded.iter().all(|file| file.size_bytes as u64 == 60 * MIB), "{recorded:#?}");
    json!({"imported": recorded.len(), "files_recorded": recorded.len()})
}

/// RAD-IMPORT-0179: two good files of one movie.
async fn movie_with_two_files() -> Value {
    let show = Show::movie(&[]).await;
    let (first, second) = (format!("{MOVIE_RELEASE}.mkv"), format!("{MOVIE_RELEASE}.second.mkv"));
    let download = show
        .import("two-files", None, &[(&first, 1080, 60 * MIB), (&second, 1080, FULL_SIZE)])
        .await;
    assert_eq!(download.result.decision, ImportDecision::Imported, "{:?}", download.result);
    json!({"imported": show.library_files().await.len()})
}

/// RAD-IMPORT-0227..0229: a movie download that does not name its title id.
/// With `grabbed` only the grab says which movie it is; without, the release
/// name does.
async fn movie_without_title_id(grabbed: bool) -> Value {
    let show = Show::movie(&[]).await;
    let folder = download_folder(&[("AFDAFD.mkv", 1080, FULL_SIZE)]);
    let mut completed =
        show.completed("no-title-id", (!grabbed).then_some(MOVIE_RELEASE), folder.path());
    completed.parameters.clear();
    if grabbed {
        show.grabbed_as(&completed, &show.title, MOVIE_RELEASE, SubmissionScope::Title).await;
    }
    let download = show.finish(&completed).await;
    json!({
        "accepted": download.result.decision == ImportDecision::Imported
            && download.result.title_id.as_deref() == Some(show.title.id.as_str())
            && show.library_files().await.len() == 1,
    })
}

/// RAD-IMPORT-0230: the operator picks a movie the grab was not for. The same
/// download is accepted for the movie it was grabbed for.
async fn movie_grabbed_for_another() -> Value {
    let show = Show::movie(&[]).await;
    let other_root = tempfile::tempdir().expect("library root");
    let other =
        crate::seed_title(&show.ctx, MediaFacet::Movie, "Other Movie", other_root.path()).await;
    let mut user = show.user.clone();
    user.authorization
        .default_library
        .insert(LibraryPermissionMask::from_permissions([LibraryPermission::ResolveImports]));
    let mut accepted = Vec::new();
    for (item, grabbed_for) in [("grabbed-for-other", &other), ("grabbed-for-it", &show.title)] {
        let folder = download_folder(&[("AFDAFD.mkv", 1080, FULL_SIZE)]);
        let mut completed = show.completed(item, None, folder.path());
        completed.parameters.clear();
        show.grabbed_as(&completed, grabbed_for, MOVIE_RELEASE, SubmissionScope::Title).await;
        let result = show
            .app
            .trigger_manual_import(&user, &completed, Some(&show.title.id))
            .await
            .expect("the import returns a result");
        accepted.push(result.decision == ImportDecision::Imported);
    }
    assert!(accepted[1], "the grabbed movie is accepted");
    json!({"accepted": accepted[0]})
}

/// Only the keys the reference asserts are compared.
fn check(suite: &mut Suite, case: &Value, actual: &Value) {
    let expect = &case["expect"];
    let seen: serde_json::Map<String, Value> = expect
        .as_object()
        .expect("expect")
        .keys()
        .map(|key| (key.clone(), actual[key].clone()))
        .collect();
    suite.check(case["id"].as_str().expect("id"), expect.clone(), Value::Object(seen));
}

/// The corpus cases in `ids` that the suite wants.
fn wanted(suite: &Suite, file: &str, ids: &[&str]) -> Vec<Value> {
    let mut cases = crate::cases(file, ids);
    cases.retain(|case| suite.wants(case["id"].as_str().expect("id")));
    cases
}

pub async fn run_series(suite: &mut Suite) {
    for case in wanted(
        suite,
        APPROVED,
        &[
            "SON-IMPORT-0130",
            "SON-IMPORT-0131",
            "SON-IMPORT-0132",
            "SON-IMPORT-0133",
            "SON-IMPORT-0134",
            "SON-IMPORT-0135",
            "SON-IMPORT-0137",
            "SON-IMPORT-0150",
        ],
    ) {
        let actual = match case["id"].as_str().unwrap() {
            "SON-IMPORT-0133" => five_episodes_one_twice().await,
            "SON-IMPORT-0134" => {
                let show = Show::new("Series Title", &[MOVE_FILES]).await;
                show.episode(1).await;
                let moved = moved_files(&show, &episode_file(1), 720).await;
                json!({"calls": {"UpgradeEpisodeFile(copyOnly: false)": moved}})
            }
            "SON-IMPORT-0135" => {
                let (events, _) = first_file_of_an_episode().await;
                assert_eq!(events, [1], "one event, for one file");
                json!({"events": {"EpisodeImportedEvent": events.len()}})
            }
            "SON-IMPORT-0137" => large_and_small_file_of_one_episode().await,
            "SON-IMPORT-0150" => {
                let release =
                    case["input"]["given"]["decisions"][0]["scene_name"].as_str().expect("scene name");
                let show = Show::new("Series Title", &[]).await;
                show.episode(1).await;
                let recorded = recorded_scene_name(&show, release, "S01E01.mkv").await;
                let call = format!(
                    "UpgradeEpisodeFile(copyOnly: false) with SceneName {}",
                    recorded.as_str().unwrap_or("none")
                );
                json!({"calls": {call: show.library_files().await.len()}})
            }
            _ => approved_and_refused(&case).await,
        };
        check(suite, &case, &actual);
    }
    for case in wanted(
        suite,
        EPISODE_TITLE,
        &["SON-IMPORT-0163", "SON-IMPORT-0164", "SON-IMPORT-0166"],
    ) {
        let actual = untitled_episode(&case).await;
        check(suite, &case, &actual);
    }
    for case in wanted(suite, FOLDER, &["SON-IMPORT-0189", "SON-IMPORT-0190", "SON-IMPORT-0200"]) {
        let actual = if case["id"] == "SON-IMPORT-0200" {
            special_named_by_title(&case).await
        } else {
            let (release, file) = release_and_file(&case);
            json!({"accepted": sole_file_imports(&release, &file).await})
        };
        check(suite, &case, &actual);
    }
    for case in wanted(suite, GRAB, &["SON-IMPORT-0204", "SON-IMPORT-0205"]) {
        let (release, _) = release_and_file(&case);
        let actual = json!({"accepted": sole_file_imports(&release, "S01E01.mkv").await});
        check(suite, &case, &actual);
    }
    for case in wanted(suite, DROP_FOLDER, &["SON-IMPORT-0046"]) {
        let archive = case["input"]["given"]["files_recursive"][0].as_str().expect("archive");
        let show = Show::new("Series Title", &[]).await;
        let actual = only_an_archive(&show, archive.rsplit('/').next().unwrap()).await;
        check(suite, &case, &actual);
    }
    for case in wanted(suite, UPGRADE, &["SON-IMPORT-0258"]) {
        let (_, deleted) = first_file_of_an_episode().await;
        check(suite, &case, &json!({"calls": {"MediaFileService.Delete(any)": deleted}}));
    }
    let double = wanted(suite, UPGRADE, &["SON-IMPORT-0251", "SON-IMPORT-0256"]);
    if !double.is_empty() {
        let actual = two_episode_upgrade().await;
        for case in &double {
            check(suite, case, &actual);
        }
    }
}

pub async fn run_movies(suite: &mut Suite) {
    let movie_file = format!("{MOVIE_RELEASE}.mkv");
    for mut case in wanted(
        suite,
        RAD_APPROVED,
        &[
            "RAD-IMPORT-0176",
            "RAD-IMPORT-0178",
            "RAD-IMPORT-0179",
            "RAD-IMPORT-0180",
            "RAD-IMPORT-0181",
            "RAD-IMPORT-0194",
        ],
    ) {
        let actual = match case["id"].as_str().unwrap() {
            "RAD-IMPORT-0176" => movie_beside_broken_files(false).await,
            "RAD-IMPORT-0178" => {
                case["expect"].as_object_mut().unwrap().remove("results");
                movie_beside_broken_files(true).await
            }
            "RAD-IMPORT-0179" => movie_with_two_files().await,
            "RAD-IMPORT-0180" => {
                let show = Show::movie(&[MOVE_FILES]).await;
                let moved = moved_files(&show, &movie_file, 1080).await;
                json!({"file_placed_times": show.library_files().await.len(), "copy_only": moved == 0})
            }
            "RAD-IMPORT-0181" => {
                let show = Show::movie(&[]).await;
                show.import("event", None, &[(&movie_file, 1080, FULL_SIZE)]).await;
                json!({"movie_file_imported_events": show.import_events().await.len()})
            }
            _ => {
                let release =
                    case["input"]["given"]["decisions"][0]["scene_name"].as_str().expect("scene name");
                let show = Show::movie(&[]).await;
                let recorded = recorded_scene_name(&show, release, "AFDAFD.mkv").await;
                json!({
                    "file_placed_times": show.library_files().await.len(),
                    "recorded_scene_name": recorded,
                })
            }
        };
        check(suite, &case, &actual);
    }
    for case in wanted(
        suite,
        RAD_SPECS,
        &["RAD-IMPORT-0227", "RAD-IMPORT-0228", "RAD-IMPORT-0229", "RAD-IMPORT-0230"],
    ) {
        let actual = match case["id"].as_str().unwrap() {
            "RAD-IMPORT-0229" => movie_without_title_id(true).await,
            "RAD-IMPORT-0230" => movie_grabbed_for_another().await,
            _ => movie_without_title_id(false).await,
        };
        check(suite, &case, &actual);
    }
    for case in wanted(suite, RAD_DROP_FOLDER, &["RAD-IMPORT-0045"]) {
        let archive = case["input"]["given"]["files_recursive"][0].as_str().expect("archive");
        let show = Show::movie(&[]).await;
        let mut actual = only_an_archive(&show, archive.rsplit('/').next().unwrap()).await;
        // Radarr's case has the number of results under `results`.
        actual["results"] = actual["result_count"].take();
        check(suite, &case, &actual);
    }
}
