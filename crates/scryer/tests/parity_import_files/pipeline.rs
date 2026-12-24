//! Parity net, import area, suite `son_import_pipeline` (P115): what one
//! completed download does to a series library, through the whole import
//! (`import_completed_download` -> `import_series_download`,
//! import/workflow/series.rs), with real files, real rows and the captured
//! recycle bin setting (off).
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
// fork (P115)

use std::path::Path;
use std::sync::Arc;

use scryer_application::testing::AppUseCaseTestExt;
use scryer_application::{
    AppUseCase, ClientJobLocator, IMPORT_MODE_KEY, ImportArtifact, ImportArtifactRepository,
    MediaFileRepository,
    RECYCLE_BIN_ENABLED_KEY, RENAME_TEMPLATE_SERIES_GLOBAL_KEY, SETTINGS_SCOPE_MEDIA, SETTINGS_SCOPE_SYSTEM,
    SaveQualityProfileSettings, SettingsRepository, ShowRepository, TitleMediaFile,
    import_completed_download,
};
use scryer_domain::{
    Collection, CollectionType, CompletedDownload, Episode, EpisodeType, Id, ImportDecision,
    ImportResult, ImportSkipReason, MediaFacet, MediaFileDeletedReason, Title, User,
};
use scryer_infrastructure_sql::types::SettingDefinitionSeed;
use scryer_infrastructure_workflow::workflow::{
    file_importer::FsFileImporter, stores::ImportStore,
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

/// Length of the committed clips; the seeded episodes say the same.
const CLIP_SECONDS: i64 = 20;
const MIB: u64 = 1024 * 1024;
/// Above the size a series sample may have.
const FULL_SIZE: u64 = 52 * MIB;

/// One file of a download: name, height of the clip, padded size.
type Source<'a> = (&'a str, u32, u64);

/// A series with season 1 and the specials in the catalog and an empty library root.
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
        let app = ctx.app.with_test_overrides(|builder| {
            builder
                .with_imports(Arc::new(ImportStore::new(ctx.db.datastore())))
                .with_file_importer(Arc::new(FsFileImporter::new()))
                .with_media_files(Arc::new(ctx.media_files.clone()))
                .with_acquisition_scope_states(Arc::new(ctx.library_state.clone()))
        });
        let root = tempfile::tempdir().expect("library root");
        let title = crate::seed_title(&ctx, MediaFacet::Series, name, root.path()).await;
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
            duration_seconds: Some(CLIP_SECONDS),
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
        let folder = tempfile::tempdir().expect("download folder");
        for (name, height, size) in files {
            let path = folder.path().join(name);
            std::fs::copy(clip(*height), &path).expect("copy clip");
            // The sparse tail only changes the size; the clip still probes.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_len(*size))
                .expect("pad clip");
        }
        self.import_folder(item, release_name, folder).await
    }

    async fn import_folder(
        &self,
        item: &str,
        release_name: Option<&str>,
        folder: tempfile::TempDir,
    ) -> Download {
        let completed = CompletedDownload {
            subtitle_paths: Vec::new(),
            client_type: "nzbget".to_string(),
            client_id: "parity-client".to_string(),
            download_client_item_id: item.to_string(),
            download_id: None,
            name: format!("download-{item}"),
            release_name: release_name.map(str::to_string),
            dest_dir: folder.path().to_string_lossy().into_owned(),
            category: None,
            size_bytes: None,
            completed_at: None,
            parameters: vec![
                ("*scryer_title_id".to_string(), self.title.id.clone()),
                ("*scryer_facet".to_string(), "series".to_string()),
            ],
            posted_file_names: Vec::new(),
        };
        let result = import_completed_download(&self.app, &self.user, &completed)
            .await
            .expect("the import returns a result");
        let artifacts = ImportStore::new(self.ctx.db.datastore())
            .list_by_source_identity(&ClientJobLocator::for_import_artifact(
                Some(&completed.client_id),
                &completed.client_type,
                item,
            ))
            .await
            .expect("list artifacts");
        Download { result, artifacts }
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

pub async fn run(suite: &mut Suite) {
    for case in crate::cases(APPROVED, &["SON-IMPORT-0133", "SON-IMPORT-0137"]) {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let actual = match id {
            "SON-IMPORT-0133" => five_episodes_one_twice().await,
            _ => large_and_small_file_of_one_episode().await,
        };
        check(suite, &case, &actual);
    }
    for case in
        crate::cases(EPISODE_TITLE, &["SON-IMPORT-0163", "SON-IMPORT-0164", "SON-IMPORT-0166"])
    {
        if suite.wants(case["id"].as_str().unwrap()) {
            let actual = untitled_episode(&case).await;
            check(suite, &case, &actual);
        }
    }
    for case in crate::cases(FOLDER, &["SON-IMPORT-0200"]) {
        if suite.wants("SON-IMPORT-0200") {
            let actual = special_named_by_title(&case).await;
            check(suite, &case, &actual);
        }
    }
    let double = crate::cases(UPGRADE, &["SON-IMPORT-0251", "SON-IMPORT-0256"]);
    if double.iter().any(|case| suite.wants(case["id"].as_str().unwrap())) {
        let actual = two_episode_upgrade().await;
        for case in &double {
            if suite.wants(case["id"].as_str().unwrap()) {
                check(suite, case, &actual);
            }
        }
    }
}
