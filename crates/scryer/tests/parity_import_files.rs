//! Parity net, import area, stream `import_files` (P53): what happens to the
//! files and records of a library when a media file is deleted by a person
//! and when an upgrade replaces one. The real app runs in-process
//! (`common::TestContext`: temp SQLite, `FsFileImporter`, the recycle bin on a
//! temp dir), as in integration_upgrade.rs.
//!
//! Suites (all `scryer::parity_import_files::<fn>`) and ids:
//! - `son_import_files`: SON-IMPORT-0239..0242 (MediaFileDeletionService),
//!   0249, 0250, 0252..0255 (UpgradeMediaFileService), 5008 (deleteEmptyFolders).
//! - `rad_import_files`: RAD-IMPORT-0049..0052 (delete_movie_file),
//!   0256..0260 (upgrade_movie_file).
//! - `rad_import_scan`: RAD-IMPORT-0008, 0009, 0014, 0015 (Radarr disk_scan of a
//!   movie whose folder is missing).
//! - `son_import_writers`: SON-IMPORT-5012; `rad_import_writers`: RAD-IMPORT-5011,
//!   5012 (captured metadata consumers and root folder).
//! - `son_import_pipeline`, `rad_import_pipeline`: whole downloads through the
//!   import, with their own header in parity_import_files/pipeline.rs:
//!   SON-IMPORT-0046, 0130..0135, 0137, 0150, 0163, 0164, 0166, 0189, 0190, 0200,
//!   0204, 0205, 0251, 0256, 0258; RAD-IMPORT-0045, 0176, 0178..0181, 0194,
//!   0227..0230.
//!
//! Scryer code under test:
//! - `AppUseCase::scan_title_library` on a Movie title (library/scan/title_scan.rs:2364
//!   -> `walk_movie_library_title` :2562 -> `cleanup_missing_movie_title_records`
//!   :891), for the disk_scan cases.
//! - `AppUseCase::preview_delete_media_file` + `delete_media_file`
//!   (library/user_delete.rs:509, catalog/workflow/delete.rs:1571), the delete a
//!   person confirms: the preview's fingerprint is passed back as the
//!   confirmation.
//! - `upgrade::execute_upgrade` (import/upgrade.rs:191) through
//!   `testing::execute_upgrade_for_test`.
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | series / movie folder exists / missing | the title's recorded folder exists / is absent under a library root that exists |
//! | `root_folder_has_folders` / `root_folder_has_subfolders` true (every mapped delete given) | the library root also holds an `Other Title` folder; Scryer refuses a confirmed delete under an empty root as unmounted (`fs_safety.rs` `ensure_root_available`), the arrs' 0238/0048 |
//! | `file_exists` false / true | the media file row's path is absent / present on disk |
//! | `RecycleBin.DeleteFile(file, ..)` >= 1, `file_deleted` | the file is gone from its path after the delete (Scryer recycles or removes per the recycle-bin setting; the recycle subfolder name `Series Title` / `Movie Title` is not compared) |
//! | `MediaFileService.Delete(Manual)`, `record_deleted`, `delete_reason: Manual` | the row is gone and a `MediaFileDeleted` event with reason `Deleted` names the file |
//! | `throws: NzbDroneClientException`, `error` | `delete_media_file` returns `Err` |
//! | `delete_file_throws` / `delete_fails` | the file's folder is read-only (unix mode 0555), so neither unlink nor recycle can remove it; the test checks the folder really refuses writes (a run as root has no such failure) |
//! | upgrade: `RecycleBin.DeleteFile` / `old_file_deleted_from_disk_times` | committed recycle-bin entries whose manifest `original_file_id` is the replaced file's id |
//! | upgrade: `MediaFileService.Delete(old file, Upgrade)`, `old_record_deleted_times`, `delete_reason: Upgrade` | `MediaFileDeleted` events with reason `UpgradeCleanup` for the replaced file's id, and the replaced row gone |
//! | upgrade: `old_files_count`, `old_files` | `UpgradeOutcome.previous_path` is the replaced file's path (the outcome returns the replaced file) |
//! | upgrade `files_exist` / `existing_file_on_disk` false | the replaced row has no file on disk |
//! | upgrade expecting no throw | the call returns `Ok(Upgraded)`; both sides carry `ok` so a failed call is not read as "nothing deleted" |
//! | SON-IMPORT-5008 `deleteEmptyFolders` off / on (captured mediamanagement.json) | after deleting the only file of `Series Title/Season 01`, the season folder and the series folder both still exist / both are gone |
//! | disk_scan: root folder missing / empty / holding other movies, movie folder missing | the library root absent / present and empty / holding `OtherMovie`; the movie's recorded folder `Movies/Movie` absent; one file record `Movie.mkv` under it that is not on disk. Self-check: with the movie folder present the same scan retires the record |
//! | disk_scan `files_listed` | the scan summary's `scanned` is above zero |
//! | disk_scan `import_decisions_requested` | the summary's matched, imported or unmatched count is above zero |
//! | disk_scan `movie_folder_created` | the movie folder, or the missing root, exists after the scan (Scryer's scan creates nothing) |
//! | disk_scan `records_cleaned` | the file record is gone after the scan |
//!
//! The delete and upgrade use `Series` titles for SON ids and `Movie` titles
//! for RAD ids. SON-IMPORT-0250 links the replaced file to two episodes and
//! passes both as targets (one file shared by two episodes).
//!
//! | metadata.json: every consumer `enable` false (SON-IMPORT-5012, RAD-IMPORT-5012) | expected `side_files_written` = any consumer enabled. Actual: `get_media_settings` for a Series / Movie library reports the nfo or plexmatch write-on-import setting on, with the setting definitions the app ships (default false) seeded. Self-check: switching the nfo setting on reports a side file. Scryer has no image writer next to library files |
//! | rootfolder.json (RAD-IMPORT-5011) | the library has two roots, a non-default one first and the captured root, rebased under a temp dir, as its default; `add_title` without a root id lands the new movie under a captured root (`under_captured_root`) |
//!
//! Ignored keys: `series_path`, `root_folder`,
//! `episodes[].file.relative_path` (the paths are rebuilt under a temp dir),
//! `new_episode_file`, `errors_logged` (log counts).
//!
//! Unmapped (tests: []), with reasons:
//! - RAD-IMPORT-0010 (a missing movie folder is created when the scan setting
//!   `createEmptyMovieFolders` is on): Scryer's scan never creates a movie folder
//!   and has no such setting. Waived, D155.
//! - SON-IMPORT-5008, the disk-scan half (empty folders are deleted during
//!   disk scan): only the delete half is checked here.
// fork (P53)
#![recursion_limit = "256"]

mod common;
#[path = "parity_import_files/pipeline.rs"]
mod pipeline; // fork (P115)

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::TestContext;
use scryer_application::recycle_bin::{RECYCLE_STATUS_COMMITTED, RecycleBinConfig, RecycleManifest};
use scryer_application::testing::{
    AppUseCaseTestExt, UpgradeForTestInput, execute_upgrade_for_test,
};
use scryer_application::upgrade::UpgradeResult;
use scryer_application::{
    AppUseCase, DeleteExecutionConfirmation, InsertMediaFileInput, LibraryRepository,
    LibraryRootDraft, MediaFileRepository, TitleRepository, UpdateMediaSettings,
};
use scryer_domain::{
    DomainEventFilter, DomainEventPayload, DomainEventType, ExternalId, Id, Library,
    LibraryPermission, LibraryPermissionMask, MediaFacet, MediaFileDeletedReason, NewTitle, Title,
    User,
};
use scryer_infrastructure_sql::types::SettingDefinitionSeed;
use scryer_infrastructure_workflow::workflow::file_importer::FsFileImporter;
use scryer_parity::Suite;
use serde_json::{Value, json};

const SON_UPGRADE: &str = "corpus/reference/sonarr/import/MediaFiles.UpgradeMediaFileServiceFixture.json";
const SON_DELETE: &str =
    "corpus/reference/sonarr/import/MediaFiles.MediaFileDeletionService.DeleteEpisodeFileFixture.json";
const RAD_FILE_OPS: &str = "corpus/reference/radarr/import/file_ops.json";

fn app_with_real_fs(ctx: &TestContext) -> AppUseCase {
    ctx.app.with_test_overrides(|builder| {
        builder
            .with_media_files(Arc::new(ctx.media_files.clone()))
            .with_file_importer(Arc::new(FsFileImporter::new()))
    })
}

fn history_reader(actor: &User) -> User {
    let mut reader = actor.clone();
    reader
        .authorization
        .default_library
        .insert(LibraryPermissionMask::from_permissions([LibraryPermission::ManageTitles]));
    reader
}

/// A library of `facet` whose only root is `root`, and a title in it.
async fn seed_title(ctx: &TestContext, facet: MediaFacet, name: &str, root: &Path) -> Title {
    let now = chrono::Utc::now();
    let library_id = Id::new().0;
    let library = LibraryRepository::create(
        &ctx.libraries,
        Library {
            id: library_id.clone(),
            facet: facet.clone(),
            name: format!("Parity {name}"),
            slug: format!("parity-{}", library_id.to_lowercase()),
            is_default: false,
            roots: Vec::new(),
            created_at: now,
            updated_at: now,
        },
        vec![LibraryRootDraft {
            id: None,
            path: root.to_string_lossy().to_string(),
            is_default: true,
        }],
    )
    .await
    .expect("create library");
    let root_folder_id = library.roots.first().map(|r| r.id.clone()).expect("library root");
    let title = Title {
        id: Id::new().0,
        name: name.to_string(),
        facet,
        library_id,
        monitored: true,
        tags: vec![],
        canonical_tags: vec![],
        external_ids: vec![],
        created_by: None,
        created_at: now,
        year: Some(2019),
        overview: None,
        poster_url: None,
        poster_source_url: None,
        background_url: None,
        background_source_url: None,
        sort_title: None,
        catalog_sort_key: String::new(),
        slug: None,
        imdb_id: None,
        // The import clips are 20 s long; a one-minute title keeps the sample check out.
        runtime_minutes: Some(1),
        popularity: None,
        content_status: None,
        language: None,
        first_aired: None,
        network: None,
        studio: None,
        country: None,
        aliases: vec![],
        tagged_aliases: vec![],
        metadata_language: None,
        metadata_fetched_at: None,
        min_availability: None,
        digital_release_date: None,
        movie_release_dates: None,
        root_folder_id,
        folder_path: None,
    };
    ctx.titles.create(title.clone()).await.expect("create title")
}

async fn insert_row(ctx: &TestContext, title_id: &str, path: &Path, score: i32) -> scryer_application::TitleMediaFile {
    let file_id = ctx
        .media_files
        .insert_media_file(&InsertMediaFileInput {
            title_id: title_id.to_string(),
            file_path: path.to_string_lossy().to_string(),
            size_bytes: 22,
            quality_label: Some("720p".to_string()),
            acquisition_score: Some(score),
            ..Default::default()
        })
        .await
        .expect("insert media file");
    ctx.media_files
        .get_media_file_by_id(&file_id)
        .await
        .expect("read media file")
        .expect("media file row")
}

async fn row_exists(ctx: &TestContext, file_id: &str) -> bool {
    ctx.media_files.get_media_file_by_id(file_id).await.expect("read media file").is_some()
}

async fn file_events(app: &AppUseCase, actor: &User, title_id: &str) -> Vec<(String, MediaFileDeletedReason)> {
    app.list_domain_events(
        &history_reader(actor),
        &DomainEventFilter {
            event_types: Some(vec![DomainEventType::MediaFileDeleted]),
            title_id: Some(title_id.to_string()),
            after_sequence: Some(0),
            limit: 50,
            ..DomainEventFilter::default()
        },
    )
    .await
    .expect("list events")
    .into_iter()
    .filter_map(|event| match event.payload {
        DomainEventPayload::MediaFileDeleted(data) => data.file_id.map(|id| (id, data.reason)),
        _ => None,
    })
    .collect()
}

// -- delete -----------------------------------------------------------------

#[derive(Clone, Copy)]
struct DeleteGiven {
    folder_exists: bool,
    file_exists: bool,
    delete_fails: bool,
}

struct DeleteOutcome {
    ok: bool,
    record_deleted: bool,
    file_removed: bool,
    manual_reason: bool,
    season_dir_exists: bool,
    series_dir_exists: bool,
}

#[cfg(unix)]
fn set_read_only(dir: &Path, read_only: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if read_only { 0o555 } else { 0o755 };
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

#[cfg(not(unix))]
fn set_read_only(_dir: &Path, _read_only: bool) {
    panic!("the failing-delete case needs unix permissions");
}

async fn run_delete(facet: MediaFacet, given: DeleteGiven) -> DeleteOutcome {
    let ctx = TestContext::new().await;
    let app = app_with_real_fs(&ctx);
    let admin = ctx.app.find_or_create_default_user().await.expect("admin");
    let root = tempfile::tempdir().expect("root");
    let (folder_name, series) = match facet {
        MediaFacet::Movie => ("Movie Title", false),
        _ => ("Series Title", true),
    };
    let title = seed_title(&ctx, facet, folder_name, root.path()).await;
    let title_folder = root.path().join(folder_name);
    let file_dir = if series { title_folder.join("Season 01") } else { title_folder.clone() };
    // Every mapped given has `root_folder_has_folders` true: another title's
    // folder keeps the root non-empty (an empty root is refused as unmounted).
    std::fs::create_dir_all(root.path().join("Other Title")).expect("other title folder");
    if given.folder_exists {
        std::fs::create_dir_all(&file_dir).expect("folder");
    }
    // A recorded folder that is absent on disk is the "folder missing" given; if
    // the store refuses to record it, the title simply has no recorded folder.
    let _ = ctx.titles.set_folder_path(&title.id, &title_folder.to_string_lossy()).await;
    let file_path = file_dir.join(format!("{folder_name} - S01E01.mkv"));
    if given.file_exists {
        std::fs::write(&file_path, b"episode bytes").expect("file");
    }
    let row = insert_row(&ctx, &title.id, &file_path, 100).await;
    if given.delete_fails {
        set_read_only(&file_dir, true);
        let probe = std::fs::write(file_dir.join("probe"), b"x");
        assert!(probe.is_err(), "the folder must refuse writes; run as a non-root user");
    }

    let result = async {
        let preview = app.preview_delete_media_file(&admin, &row.id).await?;
        app.delete_media_file(
            &admin,
            &row.id,
            true,
            Some(DeleteExecutionConfirmation {
                preview_fingerprint: preview.fingerprint,
                typed_confirmation: None,
            }),
        )
        .await
    }
    .await;
    if given.delete_fails {
        set_read_only(&file_dir, false);
    }
    let manual_reason = file_events(&app, &admin, &title.id)
        .await
        .iter()
        .any(|(id, reason)| id == &row.id && *reason == MediaFileDeletedReason::Deleted);
    DeleteOutcome {
        ok: result.is_ok(),
        record_deleted: !row_exists(&ctx, &row.id).await,
        file_removed: given.file_exists && !file_path.exists(),
        manual_reason,
        season_dir_exists: file_dir.is_dir(),
        series_dir_exists: title_folder.is_dir(),
    }
}

fn delete_json(outcome: &DeleteOutcome, with_reason: bool) -> Value {
    let mut value = json!({
        "ok": outcome.ok,
        "record_deleted": outcome.record_deleted,
        "file_removed": outcome.file_removed,
    });
    if with_reason {
        value["delete_reason"] = json!(if outcome.manual_reason { "Manual" } else { "none" });
    }
    value
}

fn calls_of(expect: &Value, prefix: &str) -> u64 {
    expect["calls"]
        .as_object()
        .map(|calls| {
            calls
                .iter()
                .filter(|(key, _)| key.starts_with(prefix))
                .filter_map(|(_, n)| n.as_u64())
                .sum()
        })
        .unwrap_or(0)
}

/// The expectation of a delete case: (given, expected json).
fn son_delete_case(case: &Value) -> (DeleteGiven, Value) {
    let given = &case["input"]["given"];
    let expect = &case["expect"];
    let throws = expect.get("throws").is_some();
    let removed = calls_of(expect, "RecycleBin.DeleteFile") >= 1 && !throws;
    let record = calls_of(expect, "MediaFileService.Delete(Manual)") >= 1;
    (
        DeleteGiven {
            folder_exists: given["series_folder_exists"].as_bool().unwrap(),
            file_exists: given["file_exists"].as_bool().unwrap(),
            delete_fails: given.get("delete_file_throws").is_some(),
        },
        json!({"ok": !throws, "record_deleted": record, "file_removed": removed, "delete_reason": if record { "Manual" } else { "none" }}),
    )
}

fn rad_delete_case(case: &Value) -> (DeleteGiven, Value) {
    let given = &case["input"]["given"];
    let expect = &case["expect"];
    let throws = expect.get("error").is_some();
    let record = expect["record_deleted"].as_bool().unwrap();
    assert!(!record || expect["delete_reason"] == "Manual");
    (
        DeleteGiven {
            folder_exists: given["movie_folder_exists"].as_bool().unwrap(),
            file_exists: given["file_exists"].as_bool().unwrap(),
            delete_fails: given["delete_fails"].as_bool().unwrap(),
        },
        json!({"ok": !throws, "record_deleted": record, "file_removed": expect["file_deleted"].as_bool().unwrap_or(false), "delete_reason": if record { "Manual" } else { "none" }}),
    )
}

fn cases(file: &str, ids: &[&str]) -> Vec<Value> {
    let all: Vec<Value> = scryer_parity::corpus(file);
    all.into_iter().filter(|c| ids.contains(&c["id"].as_str().expect("id"))).collect()
}

/// A normal delete leaves the title's folders alone: control for 5008 and for
/// the failing-delete case, so those two cannot pass by never reaching a delete.
async fn delete_self_check() {
    let outcome = run_delete(
        MediaFacet::Movie,
        DeleteGiven { folder_exists: true, file_exists: true, delete_fails: false },
    )
    .await;
    assert!(outcome.ok && outcome.record_deleted && outcome.file_removed, "control delete");
}

// -- upgrade ----------------------------------------------------------------

struct UpgradeOutcomeView {
    ok: bool,
    old_removed_times: u64,
    old_record_deleted_times: u64,
    old_row_gone: bool,
    old_files: u64,
}

async fn run_upgrade(facet: MediaFacet, old_on_disk: bool, shared_by_two_episodes: bool) -> UpgradeOutcomeView {
    let ctx = TestContext::new().await;
    let app = app_with_real_fs(&ctx);
    let actor = ctx.app.find_or_create_default_user().await.expect("admin");
    let media = tempfile::tempdir().expect("media");
    let recycle = tempfile::tempdir().expect("recycle");
    let source = tempfile::tempdir().expect("source");
    let title = seed_title(&ctx, facet, "Parity Upgrade", media.path()).await;
    let old_path = media.path().join("A.Movie.2019.avi");
    if old_on_disk {
        std::fs::write(&old_path, b"old video content 720p").expect("old");
    }
    let new_source = source.path().join("A.Movie.2019.1080p.mkv");
    std::fs::write(&new_source, b"new video content 1080p better quality").expect("new");
    let new_dest = media.path().join("A.Movie.2019.1080p.mkv");
    let existing = insert_row(&ctx, &title.id, &old_path, 400).await;
    let episode_ids: Vec<String> = if shared_by_two_episodes {
        seed_two_episodes(&ctx, &title, &existing.id).await
    } else {
        vec![]
    };
    let recycle_config = RecycleBinConfig {
        enabled: true,
        base_path: recycle.path().to_path_buf(),
        retention_days: 7,
        cleanup_enabled: true,
        validation_error: None,
        source_roots: vec![media.path().to_path_buf()],
    };
    let result = execute_upgrade_for_test(
        &app,
        UpgradeForTestInput {
            actor: &actor,
            title: &title,
            existing_file: &existing,
            source_path: &new_source,
            dest_path: &new_dest,
            parsed: scryer_application::parse_release_metadata("A.Movie.2019.1080p.WEB-DL.x264"),
            final_score: 650,
            target_episode_ids: &episode_ids,
            media_root: Some(media.path().to_string_lossy().as_ref()),
            recycle_config: &recycle_config,
        },
    )
    .await;
    let old_files = match &result {
        Ok(UpgradeResult::Upgraded(outcome)) => {
            u64::from(outcome.previous_path.as_deref() == Some(&*old_path.to_string_lossy()))
        }
        _ => 0,
    };
    let ok = matches!(result, Ok(UpgradeResult::Upgraded(_)));
    let old_removed_times = recycle_entries_for(recycle.path(), &existing.id);
    let old_record_deleted_times = file_events(&app, &actor, &title.id)
        .await
        .iter()
        .filter(|(id, reason)| id == &existing.id && *reason == MediaFileDeletedReason::UpgradeCleanup)
        .count() as u64;
    UpgradeOutcomeView {
        ok,
        old_removed_times,
        old_record_deleted_times,
        old_row_gone: !row_exists(&ctx, &existing.id).await,
        old_files,
    }
}

/// Committed recycle-bin entries whose manifest names `file_id` as the original.
fn recycle_entries_for(bin: &Path, file_id: &str) -> u64 {
    let entries: Vec<PathBuf> = std::fs::read_dir(bin)
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    entries
        .iter()
        .filter_map(|dir| std::fs::read(dir.join("manifest.json")).ok())
        .filter_map(|bytes| serde_json::from_slice::<RecycleManifest>(&bytes).ok())
        .filter(|m| m.status.as_deref() == Some(RECYCLE_STATUS_COMMITTED))
        .filter(|m| m.original_file_id.as_deref() == Some(file_id))
        .count() as u64
}

/// Two episodes of a series title, both linked to the file `file_id`.
async fn seed_two_episodes(ctx: &TestContext, title: &Title, file_id: &str) -> Vec<String> {
    use scryer_application::ShowRepository;
    use scryer_domain::{Collection, CollectionType, Episode, EpisodeType};
    let collection = ctx
        .shows
        .create_collection(Collection {
            id: Id::new().0,
            title_id: title.id.clone(),
            collection_type: CollectionType::Season,
            collection_index: "1".to_string(),
            label: Some("Season 1".to_string()),
            ordered_path: None,
            narrative_order: None,
            first_episode_number: Some("1".to_string()),
            last_episode_number: Some("2".to_string()),
            monitored: true,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("collection");
    let mut ids = Vec::new();
    for number in ["1", "2"] {
        let episode = ctx
            .shows
            .create_episode(Episode {
                id: Id::new().0,
                title_id: title.id.clone(),
                collection_id: Some(collection.id.clone()),
                episode_type: EpisodeType::Standard,
                episode_number: Some(number.to_string()),
                season_number: Some("1".to_string()),
                episode_label: Some(format!("S01E0{number}")),
                title: Some(format!("Episode {number}")),
                air_date: None,
                duration_seconds: None,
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
            })
            .await
            .expect("episode");
        ctx.media_files.link_file_to_episode(file_id, &episode.id).await.expect("link");
        ids.push(episode.id);
    }
    ids
}

fn upgrade_json(kind: &str, view: &UpgradeOutcomeView) -> Value {
    match kind {
        "removed" => json!({"ok": view.ok, "old_removed_times": view.old_removed_times}),
        "record" => json!({
            "ok": view.ok,
            "old_record_deleted_times": u64::from(view.old_row_gone) * view.old_record_deleted_times,
            "delete_reason": if view.old_record_deleted_times > 0 { "Upgrade" } else { "none" },
        }),
        "old_files" => json!({"ok": view.ok, "old_files": view.old_files}),
        other => panic!("unknown kind {other}"),
    }
}

/// (kind, expected json) of an upgrade case; `old_on_disk` from the given.
fn upgrade_expected(kind: &str, case: &Value) -> Value {
    let expect = &case["expect"];
    match kind {
        "removed" => {
            let n = expect["calls"]["RecycleBin.DeleteFile"]
                .as_u64()
                .or_else(|| expect["old_file_deleted_from_disk_times"].as_u64())
                .expect("removed count");
            json!({"ok": true, "old_removed_times": n})
        }
        "record" => {
            let n = ["MediaFileService.Delete(Upgrade)", "MediaFileService.Delete(old file, Upgrade)"]
                .iter()
                .find_map(|k| expect["calls"][k].as_u64())
                .or_else(|| expect["old_record_deleted_times"].as_u64())
                .expect("record count");
            json!({"ok": true, "old_record_deleted_times": n, "delete_reason": "Upgrade"})
        }
        "old_files" => {
            let n = expect["old_files_count"].as_u64().or_else(|| expect["old_files"].as_u64()).expect("old files");
            json!({"ok": true, "old_files": n})
        }
        other => panic!("unknown kind {other}"),
    }
}

/// (id, kind) of the upgrade cases that map.
const SON_UPGRADE_IDS: [(&str, &str); 6] = [
    ("SON-IMPORT-0249", "removed"),
    ("SON-IMPORT-0250", "removed"),
    ("SON-IMPORT-0252", "record"),
    ("SON-IMPORT-0253", "record"),
    ("SON-IMPORT-0254", "removed"),
    ("SON-IMPORT-0255", "old_files"),
];
const RAD_UPGRADE_IDS: [(&str, &str); 5] = [
    ("RAD-IMPORT-0256", "removed"),
    ("RAD-IMPORT-0257", "record"),
    ("RAD-IMPORT-0258", "record"),
    ("RAD-IMPORT-0259", "removed"),
    ("RAD-IMPORT-0260", "old_files"),
];

async fn upgrade_cases(suite: &mut Suite, file: &str, facet: MediaFacet, ids: &[(&str, &str)]) {
    let all = cases(file, &ids.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    for case in &all {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let kind = ids.iter().find(|(i, _)| *i == id).map(|(_, k)| *k).unwrap();
        let given = &case["input"]["given"];
        let on_disk = given["files_exist"].as_bool().or_else(|| given["existing_file_on_disk"].as_bool()).unwrap();
        let shared = id == "SON-IMPORT-0250";
        let view = run_upgrade(facet.clone(), on_disk, shared).await;
        suite.check(id, upgrade_expected(kind, case), upgrade_json(kind, &view));
    }
}

/// An upgrade with the old file on disk recycles it exactly once: control for
/// the "not deleted again" and "record deleted" cases.
async fn upgrade_self_check() {
    let view = run_upgrade(MediaFacet::Movie, true, false).await;
    assert!(view.ok && view.old_removed_times == 1 && view.old_record_deleted_times == 1, "control upgrade");
}

// -- disk scan (Radarr ScanFixture) -----------------------------------------

const RAD_DISK_SCAN: &str = "corpus/reference/radarr/import/disk_scan.json";

/// What a title scan did, in the reference's terms.
struct ScanView {
    scan_ok: bool,
    files_listed: bool,
    movie_folder_created: bool,
    root_created: bool,
    records_cleaned: bool,
    import_decisions_requested: bool,
}

/// One movie title whose only file record is `Movies/Movie/Movie.mkv` (never on
/// disk), scanned by `scan_title_library` on a tree built to the case: the
/// library root absent, present but empty, or holding another movie's folder;
/// the movie folder absent, or (`folder_present`, the control) present.
async fn run_movie_scan(root_exists: bool, root_populated: bool, folder_present: bool) -> ScanView {
    let ctx = TestContext::new().await;
    let app = app_with_real_fs(&ctx);
    let admin = ctx.app.find_or_create_default_user().await.expect("admin");
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().join("Movies");
    let movie_folder = root.join("Movie");
    // The library is created on an existing root; the root is removed again
    // below for the "root missing" given.
    std::fs::create_dir_all(&root).expect("root");
    let title = seed_title(&ctx, MediaFacet::Movie, "Movie", &root).await;
    let _ = ctx.titles.set_folder_path(&title.id, &movie_folder.to_string_lossy()).await;
    let row = insert_row(&ctx, &title.id, &movie_folder.join("Movie.mkv"), 100).await;
    if root_populated {
        std::fs::create_dir_all(root.join("OtherMovie")).expect("other movie");
    }
    if folder_present {
        std::fs::create_dir_all(&movie_folder).expect("movie folder");
    }
    if !root_exists {
        std::fs::remove_dir_all(&root).expect("remove root");
    }
    let result = app.scan_title_library(&admin, &title.id).await;
    let summary = result.as_ref().ok();
    ScanView {
        scan_ok: result.is_ok(),
        files_listed: summary.is_some_and(|s| s.scanned > 0),
        movie_folder_created: !folder_present && movie_folder.exists(),
        root_created: !root_exists && root.exists(),
        records_cleaned: !row_exists(&ctx, &row.id).await,
        import_decisions_requested: summary.is_some_and(|s| s.matched + s.imported + s.unmatched > 0),
    }
}

/// Control: with the movie folder present and its file gone, the same scan
/// finishes and retires the record. Without it, "records kept" could be a scan
/// that never got as far as the cleanup.
async fn scan_self_check() {
    let view = run_movie_scan(true, true, true).await;
    assert!(view.scan_ok && view.records_cleaned, "control scan must retire the record of a file gone from a present folder");
}

fn scan_given(case: &Value) -> (bool, bool) {
    let given = &case["input"]["given"];
    let populated = given["root_subfolders"].as_array().is_some_and(|folders| !folders.is_empty());
    (given["root_folder_exists"] == json!(true), populated)
}

// -- settings-gated writers and root assignment --------------------------

fn boolean_setting(key: &str) -> SettingDefinitionSeed {
    // The definitions the app ships (scryer/src/settings_bootstrap.rs:1160-1202).
    SettingDefinitionSeed {
        category: "media".into(),
        scope: "system".into(),
        key_name: key.into(),
        data_type: "boolean".into(),
        default_value_json: "\"false\"".into(),
        is_sensitive: false,
        validation_json: None,
    }
}

/// Whether an import into a `facet` library would write a side file (nfo or
/// plexmatch), as the app's media settings report it. With `enable_nfo` the
/// nfo setting is switched on first (control).
async fn side_files_written(facet: MediaFacet, enable_nfo: bool) -> bool {
    let ctx = TestContext::new().await;
    ctx.settings_store
        .batch_ensure_setting_definitions(vec![
            boolean_setting("nfo.write_on_import.movie"),
            boolean_setting("nfo.write_on_import.series"),
            boolean_setting("nfo.write_on_import.anime"),
            boolean_setting("plexmatch.write_on_import.series"),
            boolean_setting("plexmatch.write_on_import.anime"),
        ])
        .await
        .expect("seed writer setting definitions");
    let admin = ctx.app.find_or_create_default_user().await.expect("admin");
    if enable_nfo {
        ctx.app
            .update_media_settings(
                &admin,
                facet.clone(),
                UpdateMediaSettings {
                    required_audio_languages: None,
                    preferred_audio_languages: None,
                    optional_audio_languages: None,
                    optional_audio_languages_keep_searching: None,
                    folder_template: None,
                    season_folder_template: None,
                    specials_folder_template: None,
                    use_season_folders: None,
                    rename_enabled: None,
                    rename_template: None,
                    rename_collision_policy: None,
                    rename_missing_metadata_policy: None,
                    filler_policy: None,
                    recap_policy: None,
                    monitor_specials: None,
                    inter_season_movies: None,
                    monitor_filler_movies: None,
                    nfo_write_on_import: Some(true),
                    plexmatch_write_on_import: None,
                    import_mode: None,
                    set_permissions_linux: None,
                    file_chmod: None,
                    folder_chmod: None,
                    chown_group: None,
                    movie_availability: Default::default(),
                },
            )
            .await
            .expect("enable nfo");
    }
    let settings = ctx.app.get_media_settings(&admin, facet).await.expect("media settings");
    settings.nfo_write_on_import || settings.plexmatch_write_on_import.unwrap_or(false)
}

/// metadata.json (both arrs): one entry per metadata consumer with an `enable`
/// flag; a side file is written when any consumer is enabled.
fn captured_metadata_written(app: &str) -> bool {
    let consumers: Vec<Value> = scryer_parity::corpus(&format!("corpus/captured/{app}/config/metadata.json"));
    consumers.iter().any(|consumer| consumer["enable"] == json!(true))
}

async fn metadata_check(app: &str, facet: MediaFacet) -> (Value, Value) {
    // Control: the nfo setting is read, not a constant.
    assert!(side_files_written(facet.clone(), true).await, "control: nfo setting on must report a side file");
    (
        json!({"side_files_written": captured_metadata_written(app)}),
        json!({"side_files_written": side_files_written(facet, false).await}),
    )
}

/// Which root a new movie lands under: the library has a non-default root
/// first and the captured root (rebased under a temp dir) as its default.
async fn new_movie_root(default_root: &Path, other_root: &Path) -> PathBuf {
    let ctx = TestContext::new().await;
    // The root list mirrors into the movies.root_folders setting, which the app
    // seeds at startup (scryer/src/settings_bootstrap.rs).
    ctx.settings_store
        .batch_ensure_setting_definitions(vec![
            SettingDefinitionSeed {
                category: "media".into(),
                scope: "media".into(),
                key_name: "movies.root_folders".into(),
                data_type: "json".into(),
                default_value_json: "[]".into(),
                is_sensitive: false,
                validation_json: None,
            },
            SettingDefinitionSeed {
                category: "media".into(),
                scope: "media".into(),
                key_name: "movies.path".into(),
                data_type: "string".into(),
                default_value_json: "\"/data/movies\"".into(),
                is_sensitive: false,
                validation_json: None,
            },
        ])
        .await
        .expect("seed root folders definition");
    let admin = ctx.app.find_or_create_default_user().await.expect("admin");
    let library_id = scryer_domain::default_library_id_for_facet(&MediaFacet::Movie);
    let removed = LibraryRepository::get_by_id(&ctx.libraries, &library_id)
        .await
        .expect("default library")
        .expect("default library row")
        .roots
        .into_iter()
        .map(|root| root.id)
        .collect();
    let updated = ctx
        .app
        .update_library_with_outcome(
            &admin,
            &library_id,
            None,
            Some(vec![
                LibraryRootDraft { id: None, path: other_root.to_string_lossy().to_string(), is_default: false },
                LibraryRootDraft { id: None, path: default_root.to_string_lossy().to_string(), is_default: true },
            ]),
            Some(removed),
            None,
        )
        .await
        .expect("configure roots");
    let title = ctx
        .app
        .add_title(
            &admin,
            NewTitle {
                name: "Parity Root Movie".into(),
                facet: MediaFacet::Movie,
                monitored: false,
                external_ids: vec![ExternalId::new("tmdb", "424242")],
                root_folder_id: None,
                year: Some(2024),
                ..Default::default()
            },
        )
        .await
        .expect("add movie");
    let root = updated
        .library
        .roots
        .iter()
        .find(|root| root.id == title.root_folder_id)
        .expect("the new title's root is one of the library's");
    PathBuf::from(&root.path)
}

async fn root_assignment_check() -> (Value, Value) {
    let roots: Vec<Value> = scryer_parity::corpus("corpus/captured/radarr/config/rootfolder.json");
    let tmp = tempfile::tempdir().expect("tmp");
    let rebase = |reference: &str| tmp.path().join(reference.trim_start_matches('/'));
    let captured: Vec<PathBuf> = roots.iter().map(|root| rebase(root["path"].as_str().expect("root path"))).collect();
    let other = rebase("/parity-other-root");
    for dir in captured.iter().chain([&other]) {
        std::fs::create_dir_all(dir).expect("root dir");
    }
    // The first captured root is the default; the others are configured too.
    let landed = new_movie_root(&captured[0], &other).await;
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    (
        json!({"under_captured_root": true}),
        json!({"under_captured_root": captured.iter().any(|root| canonical(root) == canonical(&landed))}),
    )
}

// -- suites -------------------------------------------------------------------

#[tokio::test]
async fn son_import_files() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::son_import_files") else { return };
    delete_self_check().await;
    upgrade_self_check().await;
    for case in cases(SON_DELETE, &["SON-IMPORT-0239", "SON-IMPORT-0240", "SON-IMPORT-0241", "SON-IMPORT-0242"]) {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let (given, expected) = son_delete_case(&case);
        let outcome = run_delete(MediaFacet::Series, given).await;
        suite.check(id, expected, delete_json(&outcome, true));
    }
    upgrade_cases(&mut suite, SON_UPGRADE, MediaFacet::Series, &SON_UPGRADE_IDS).await;
    if suite.wants("SON-IMPORT-5008") {
        let config: Value = scryer_parity::corpus("corpus/captured/sonarr/config/mediamanagement.json");
        let delete_empty = config["deleteEmptyFolders"].as_bool().expect("deleteEmptyFolders");
        let outcome = run_delete(
            MediaFacet::Series,
            DeleteGiven { folder_exists: true, file_exists: true, delete_fails: false },
        )
        .await;
        suite.check(
            "SON-IMPORT-5008",
            json!({"season_dir_exists": !delete_empty, "series_dir_exists": !delete_empty}),
            json!({"season_dir_exists": outcome.season_dir_exists, "series_dir_exists": outcome.series_dir_exists}),
        );
    }
    suite.finish();
}

#[tokio::test]
async fn rad_import_files() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::rad_import_files") else { return };
    delete_self_check().await;
    upgrade_self_check().await;
    for case in cases(RAD_FILE_OPS, &["RAD-IMPORT-0049", "RAD-IMPORT-0050", "RAD-IMPORT-0051", "RAD-IMPORT-0052"]) {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let (given, expected) = rad_delete_case(&case);
        let outcome = run_delete(MediaFacet::Movie, given).await;
        suite.check(id, expected, delete_json(&outcome, true));
    }
    upgrade_cases(&mut suite, RAD_FILE_OPS, MediaFacet::Movie, &RAD_UPGRADE_IDS).await;
    suite.finish();
}

#[tokio::test]
async fn rad_import_scan() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::rad_import_scan") else { return };
    scan_self_check().await;
    for case in cases(RAD_DISK_SCAN, &["RAD-IMPORT-0008", "RAD-IMPORT-0009", "RAD-IMPORT-0014", "RAD-IMPORT-0015"]) {
        let id = case["id"].as_str().unwrap();
        if !suite.wants(id) {
            continue;
        }
        let (root_exists, populated) = scan_given(&case);
        let view = run_movie_scan(root_exists, populated, false).await;
        let actual = json!({
            "files_listed": view.files_listed,
            "movie_folder_created": view.movie_folder_created || view.root_created,
            "records_cleaned": view.records_cleaned,
            "import_decisions_requested": view.import_decisions_requested,
        });
        // Only the keys the reference asserts are compared.
        let mut expected = serde_json::Map::new();
        let mut observed = serde_json::Map::new();
        for (key, value) in case["expect"].as_object().expect("expect") {
            if let Some(seen) = actual.get(key) {
                expected.insert(key.clone(), value.clone());
                observed.insert(key.clone(), seen.clone());
            }
        }
        suite.check(id, Value::Object(expected), Value::Object(observed));
    }
    suite.finish();
}

#[tokio::test]
async fn son_import_writers() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::son_import_writers") else { return };
    if suite.wants("SON-IMPORT-5012") {
        let (expected, actual) = metadata_check("sonarr", MediaFacet::Series).await;
        suite.check("SON-IMPORT-5012", expected, actual);
    }
    suite.finish();
}

#[tokio::test]
async fn rad_import_writers() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::rad_import_writers") else { return };
    if suite.wants("RAD-IMPORT-5012") {
        let (expected, actual) = metadata_check("radarr", MediaFacet::Movie).await;
        suite.check("RAD-IMPORT-5012", expected, actual);
    }
    if suite.wants("RAD-IMPORT-5011") {
        let (expected, actual) = root_assignment_check().await;
        suite.check("RAD-IMPORT-5011", expected, actual);
    }
    suite.finish();
}

#[tokio::test]
async fn son_import_pipeline() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::son_import_pipeline") else { return };
    pipeline::run_series(&mut suite).await;
    suite.finish();
}

#[tokio::test]
async fn rad_import_pipeline() {
    let Some(mut suite) = Suite::open("scryer::parity_import_files::rad_import_pipeline") else { return };
    pipeline::run_movies(&mut suite).await;
    suite.finish();
}
