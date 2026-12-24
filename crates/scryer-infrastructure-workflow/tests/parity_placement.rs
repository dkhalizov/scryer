//! Parity net, import area, stream `placement` (P53): how `FsFileImporter`
//! (scryer-infrastructure-workflow) places a file on a real temp tree. The
//! application crate's parity binary cannot call it (this crate depends on
//! scryer-application), so these suites live here.
//!
//! Suites (all `scryer-infrastructure-workflow::parity_placement::<fn>`):
//! - `son_placement`: SON-IMPORT-0050, 0051, 0052 (folder created), 0259
//!   (transfer onto itself), 0265 (hard link), 0268 (move on one volume),
//!   0267, 0269 (copy across devices), 0274, 0275, 0280 (a damaged copy), 0292
//!   (a folder that takes no file).
//! - `rad_placement`: RAD-IMPORT-0099, 0100 (movie folder created).
//! - `son_placement_config`, `rad_placement_config`: SON-IMPORT-5009, 5010 and
//!   RAD-IMPORT-5007, 5008 (captured fileDate and setPermissionsLinux). Private
//!   (D45): values are read at run time, the suites skip without the corpus.
//!
//! Scryer code under test:
//! - `FsFileImporter::import_file` (workflow/file_importer.rs:3389, in-process
//!   placement without a worker) and `remove_import_source_after_verified_import`
//!   (:3498), the move's second half.
//! - `import_file_across_devices`: the same placement with the hard link
//!   refused as across devices (parity-support seam, P115).
//! - `import_file_with_progress_and_permissions` (:3419), with the permissions
//!   the shipped default gives (`ImportFilePermissions`).
//! - `missing_destination_dirs` (:1232), which `prepare_import_destination`
//!   (:1260) uses to decide which folders it created (and so which get the
//!   folder mode).
//!
//! Translation table (reference -> Scryer):
//!
//! | Reference | Scryer |
//! |---|---|
//! | EpisodeFolderCreatedEvent (SeriesFolder / SeasonFolder) count n | the number of folders `missing_destination_dirs(<season folder>)` lists that equal the series / season folder, on a temp tree where the root exists and the series / season folder exist or not as in the case. The event itself has no counterpart (D75(4)); the list is what placement creates and applies the folder mode to |
//! | MovieFolderCreatedEvent count n (RAD 0099, 0100) | the same list for the movie folder |
//! | TransferFile(source == target, HardLink) throws, TryCreateHardLink 0 | `import_file(src, src, HardlinkOrCopy)` returns `Err`, and the source still holds its bytes with a single link (nothing linked to itself) |
//! | TransferFile HardLink, result `HardLink` | `ImportStrategy::HardLink` and the target is the same inode as the source with the source's bytes |
//! | TransferFile Move on one mount: MoveFile 1, CopyFile 0, DeleteFile 0 | `import_file(.., Move)` then the cleanup the import worker runs after the record is saved: no byte copy (`strategy != Copy`), source gone, target holds the source's bytes (Scryer's Move links first, then removes the source) |
//! | Move or Copy between two mounts (0267), Copy (0269) | Move or HardlinkOrCopy with the hard link refused as across devices: Scryer copies only when it cannot link. `CopyFile` 1 = `ImportStrategy::Copy` with the source's bytes at the target, `DeleteFile(source)` 1 = the source is gone after the cleanup the import worker runs |
//! | the target appears with 900 bytes (0274, 0275, 0280) | the copy has a wrong byte before Scryer verifies it. `DeleteFile(target)` 1 = the target is gone. A failing `DeleteFile(target)` leaves it there, and the call still returns `Err`. The source is always intact |
//! | `CopyFile` fails (0292) | the target folder is read-only (mode 0555), so neither a link nor a copy can be made in it; the test checks that the folder really refuses files (a run as root has no such failure) |
//! | mediamanagement.json `fileDate` `none` | the placed file keeps the mtime the source had (a fixed 2001 timestamp): `mtime_unchanged` true. Any other captured value expects the date to change, which Scryer never does (no file-date setting): red |
//! | mediamanagement.json `setPermissionsLinux` false / true | with `ImportFilePermissions { set_permissions_linux: false, file_chmod: 0600, folder_chmod: 700 }` the placed file and the folders created for it keep the modes they would have without the setting. Expected `mode_unchanged` = !captured value. Self-check: the same call with the setting on does change the file mode |
//!
//! Ignored keys: `mounts` (both roots are folders of one temp volume),
//! `existing_files` sizes beyond the source's 1000 bytes, `note`.
//!
//! Unmapped (tests: []), with reasons:
//! - SON-IMPORT-0260 (hard link to the same path in another case): depends on
//!   the volume's case sensitivity (APFS folds, ext4 does not); no stable
//!   expectation on a temp dir.
//! - SON-IMPORT-0266 (a hard link that returns false throws): Scryer falls back
//!   to a verified copy; a hard-link-only mode does not exist (D155).
//! - SON-IMPORT-0273, 0276 (size compare counts): counts of GetFileSize calls
//!   are mock-call internals (D155).
//! - SON-IMPORT-0262, 0263, 0277..0279: mapped in
//!   crates/scryer-application/tests/parity_import/import_orchestration.rs.

#![cfg(unix)]

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use scryer_application::{FileImporter, ImportFilePermissions};
use scryer_domain::{ImportMode, ImportStrategy};
use scryer_infrastructure_workflow::file_importer::{
    FsFileImporter, import_file_across_devices, missing_destination_dirs,
};
use scryer_parity::Suite;
use serde_json::{Value, json};

const SON_TRANSFER: &str = "corpus/reference/sonarr/import/Common.DiskTests.DiskTransferServiceFixture.json";
const SON_MOVING: &str =
    "corpus/reference/sonarr/import/MediaFiles.EpisodeFileMovingServiceTests.MoveEpisodeFileFixture.json";
const RAD_FILE_OPS: &str = "corpus/reference/radarr/import/file_ops.json";

/// `/C/Test/x` and `C:\Test\x` -> `<dir>/C/Test/x`.
fn rebase(dir: &Path, reference: &str) -> PathBuf {
    let normalized = reference.replace('\\', "/").replace(':', "");
    dir.join(normalized.trim_start_matches('/'))
}

fn write_source(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, vec![b's'; bytes]).expect("write source");
}

/// (id, given, expect) of the corpus cases `ids` names that the suite wants.
fn cases(suite: &Suite, file: &str, ids: &[&str]) -> Vec<(String, Value, Value)> {
    let all: Vec<Value> = scryer_parity::corpus(file);
    all.iter()
        .filter_map(|case| {
            let id = case["id"].as_str()?;
            (ids.contains(&id) && suite.wants(id)).then(|| {
                (id.to_string(), case["input"]["given"].clone(), case["expect"].clone())
            })
        })
        .collect()
}

fn folder_count(missing: &[PathBuf], folder: &Path) -> u64 {
    missing.iter().filter(|p| p.as_path() == folder).count() as u64
}

/// Sonarr folder-created events: the series and season folders the placement
/// would create, from a temp tree built to the case's existence flags.
fn son_folders_created(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let root = rebase(dir, given["root_folder"].as_str().expect("root_folder"));
    let series = rebase(dir, given["series_path"].as_str().expect("series_path"));
    let season = rebase(dir, given["built_season_path"].as_str().expect("built_season_path"));
    if given["root_folder_exists"] == json!(true) {
        std::fs::create_dir_all(&root).expect("root");
    }
    if given["series_folder_exists"] == json!(true) {
        std::fs::create_dir_all(&series).expect("series");
    }
    if given["season_folder_exists"] == json!(true) {
        std::fs::create_dir_all(&season).expect("season");
    }
    let missing = missing_destination_dirs(&season);
    let mut expected = serde_json::Map::new();
    let mut actual = serde_json::Map::new();
    for (key, count) in expect["events"].as_object().expect("events") {
        let folder = if key.ends_with("SeriesFolder") { &series } else { &season };
        expected.insert(key.clone(), count.clone());
        actual.insert(key.clone(), json!(folder_count(&missing, folder)));
    }
    (Value::Object(expected), Value::Object(actual))
}

/// Radarr: the movie folder under an existing root, existing or not.
fn rad_folder_created(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let root = rebase(dir, "/C/Test/Movies");
    let movie = root.join("Movie");
    if given["root_folder_exists"] == json!(true) {
        std::fs::create_dir_all(&root).expect("root");
    }
    if given["movie_folder_exists"] == json!(true) {
        std::fs::create_dir_all(&movie).expect("movie");
    }
    let missing = missing_destination_dirs(&movie);
    (
        expect["movie_folder_created_events"].clone(),
        json!(folder_count(&missing, &movie)),
    )
}

fn link_count(path: &Path) -> u64 {
    std::fs::metadata(path).expect("metadata").nlink()
}

/// Sonarr 0259: a file transferred onto itself.
async fn transfer_onto_itself(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let source = rebase(dir, given["source"].as_str().expect("source"));
    let target = rebase(dir, given["target"].as_str().expect("target"));
    let size = given["existing_files"][given["source"].as_str().expect("source")]
        .as_u64()
        .expect("size") as usize;
    write_source(&source, size);
    let result = FsFileImporter::new()
        .import_file(&source, &target, ImportMode::HardlinkOrCopy, None)
        .await;
    let intact = std::fs::read(&source).is_ok_and(|b| b == vec![b's'; size]);
    // TryCreateHardLink called 0 times: nothing was linked to the source.
    let unlinked = link_count(&source) == 1;
    (
        json!({"throws": expect.get("throws").is_some(), "source_intact": true, "source_unlinked": true}),
        json!({"throws": result.is_err(), "source_intact": intact, "source_unlinked": unlinked}),
    )
}

/// Sonarr 0265: hard-link mode on one volume.
async fn transfer_hard_link(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let source = rebase(dir, given["source"].as_str().expect("source"));
    let target = rebase(dir, given["target"].as_str().expect("target"));
    write_source(&source, 1000);
    let placed = FsFileImporter::new()
        .import_file(&source, &target, ImportMode::HardlinkOrCopy, None)
        .await;
    let actual = match placed {
        Ok(result) => {
            let same_inode = std::fs::metadata(&source).expect("source").ino()
                == std::fs::metadata(&target).expect("target").ino();
            match result.strategy {
                ImportStrategy::HardLink if same_inode => "HardLink".to_string(),
                other => format!("{other:?}"),
            }
        }
        Err(error) => format!("Err({error})"),
    };
    (expect["result"].clone(), json!(actual))
}

/// Sonarr 0268: Move with source and target on one volume.
async fn transfer_move_one_volume(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let source = rebase(dir, given["source"].as_str().expect("source"));
    let target = rebase(dir, given["target"].as_str().expect("target"));
    write_source(&source, 1000);
    let importer = FsFileImporter::new();
    let placed = importer
        .import_file(&source, &target, ImportMode::Move, None)
        .await
        .expect("move import");
    let copied = placed.strategy == ImportStrategy::Copy;
    if let Some(guard) = placed.source_cleanup {
        importer
            .remove_import_source_after_verified_import(guard, &target)
            .await
            .expect("source cleanup");
    }
    let calls = &expect["calls"];
    let copy_calls = calls[format!("CopyFile({}, {}, false)", given["source"].as_str().unwrap(), given["target"].as_str().unwrap())]
        .as_u64()
        .expect("CopyFile count");
    (
        json!({"copied": copy_calls > 0, "source_gone": true, "target_holds_bytes": true}),
        json!({
            "copied": copied,
            "source_gone": !source.exists(),
            "target_holds_bytes": std::fs::read(&target).is_ok_and(|b| b == vec![b's'; 1000]),
        }),
    )
}

/// Sonarr 0267, 0269: source and target on two devices.
async fn transfer_across_devices(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let (source_ref, target_ref) =
        (given["source"].as_str().expect("source"), given["target"].as_str().expect("target"));
    let (source, target) = (rebase(dir, source_ref), rebase(dir, target_ref));
    write_source(&source, 1000);
    let mode = if given["mode"] == "Move" { ImportMode::Move } else { ImportMode::HardlinkOrCopy };
    let placed = import_file_across_devices(&source, &target, mode, false, false).expect("import");
    let copied = placed.strategy == ImportStrategy::Copy
        && std::fs::read(&target).is_ok_and(|b| b == vec![b's'; 1000]);
    if let Some(guard) = placed.source_cleanup {
        FsFileImporter::new()
            .remove_import_source_after_verified_import(guard, &target)
            .await
            .expect("source cleanup");
    }
    let calls = &expect["calls"];
    (
        json!({
            "copied": calls[format!("CopyFile({source_ref}, {target_ref}, false)")],
            // The case of a plain copy says nothing about the source.
            "source_deleted": calls[format!("DeleteFile({source_ref})")].as_u64().unwrap_or(0),
        }),
        json!({"copied": u64::from(copied), "source_deleted": u64::from(!source.exists())}),
    )
}

/// Sonarr 0274, 0275, 0280: the copy is not what the source was.
fn transfer_damaged_copy(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let target_ref = given["target"].as_str().expect("target");
    let source = rebase(dir, given["source"].as_str().expect("source"));
    let target = rebase(dir, target_ref);
    write_source(&source, 1000);
    let mode = if given["mode"] == "Move" { ImportMode::Move } else { ImportMode::HardlinkOrCopy };
    let cleanup_fails = given["faults"].get(format!("DeleteFile({target_ref})")).is_some();
    let result = import_file_across_devices(&source, &target, mode, true, cleanup_fails);
    let deletes = expect["calls"].get(format!("DeleteFile({target_ref})"));
    assert_eq!(target.exists(), cleanup_fails, "the damaged copy stays only when it cannot be removed");
    (
        json!({"throws": expect.get("throws").is_some(), "source_intact": true, "target_deleted": deletes}),
        json!({
            "throws": result.is_err(),
            "source_intact": std::fs::read(&source).is_ok_and(|b| b == vec![b's'; 1000]),
            "target_deleted": deletes.map(|_| u64::from(!target.exists())),
        }),
    )
}

/// Sonarr 0292: the target folder takes no file.
async fn transfer_into_read_only_folder(dir: &Path, given: &Value, expect: &Value) -> (Value, Value) {
    let source = rebase(dir, given["source"].as_str().expect("source"));
    let target = rebase(dir, given["target"].as_str().expect("target"));
    write_source(&source, 1000);
    let folder = target.parent().expect("folder");
    std::fs::create_dir_all(folder).expect("target folder");
    let set_mode = |mode| {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).expect("chmod folder");
    };
    set_mode(0o555);
    let refuses = std::fs::write(folder.join("probe"), b"x").is_err();
    let result = FsFileImporter::new()
        .import_file(&source, &target, ImportMode::HardlinkOrCopy, None)
        .await;
    set_mode(0o755);
    assert!(refuses, "a read-only folder must refuse files (not as root)");
    (
        json!({"throws": expect.get("throws").is_some(), "source_intact": true, "target_exists": false}),
        json!({
            "throws": result.is_err(),
            "source_intact": std::fs::read(&source).is_ok_and(|b| b == vec![b's'; 1000]),
            "target_exists": target.exists(),
        }),
    )
}

#[tokio::test]
async fn son_placement() {
    let mut suite = Suite::new("scryer-infrastructure-workflow::parity_placement::son_placement");
    let tmp = tempfile::tempdir().expect("tempdir");
    for (id, given, expect) in cases(&suite, SON_MOVING, &["SON-IMPORT-0050", "SON-IMPORT-0051", "SON-IMPORT-0052"]) {
        let (expected, actual) = son_folders_created(&tmp.path().join(&id), &given, &expect);
        suite.check(&id, expected, actual);
    }
    let transfers = [
        "SON-IMPORT-0259",
        "SON-IMPORT-0265",
        "SON-IMPORT-0267",
        "SON-IMPORT-0268",
        "SON-IMPORT-0269",
        "SON-IMPORT-0274",
        "SON-IMPORT-0275",
        "SON-IMPORT-0280",
        "SON-IMPORT-0292",
    ];
    for (id, given, expect) in cases(&suite, SON_TRANSFER, &transfers) {
        let dir = tmp.path().join(&id);
        let (expected, actual) = match id.as_str() {
            "SON-IMPORT-0259" => transfer_onto_itself(&dir, &given, &expect).await,
            "SON-IMPORT-0265" => transfer_hard_link(&dir, &given, &expect).await,
            "SON-IMPORT-0267" | "SON-IMPORT-0269" => transfer_across_devices(&dir, &given, &expect).await,
            "SON-IMPORT-0274" | "SON-IMPORT-0275" | "SON-IMPORT-0280" => {
                transfer_damaged_copy(&dir, &given, &expect)
            }
            "SON-IMPORT-0292" => transfer_into_read_only_folder(&dir, &given, &expect).await,
            _ => transfer_move_one_volume(&dir, &given, &expect).await,
        };
        suite.check(&id, expected, actual);
    }
    suite.finish();
}

#[test]
fn rad_placement() {
    let mut suite = Suite::new("scryer-infrastructure-workflow::parity_placement::rad_placement");
    let tmp = tempfile::tempdir().expect("tempdir");
    for (id, given, expect) in cases(&suite, RAD_FILE_OPS, &["RAD-IMPORT-0099", "RAD-IMPORT-0100"]) {
        let (expected, actual) = rad_folder_created(&tmp.path().join(&id), &given, &expect);
        suite.check(&id, expected, actual);
    }
    suite.finish();
}

fn media_management(app: &str) -> Value {
    scryer_parity::corpus(&format!("corpus/captured/{app}/config/mediamanagement.json"))
}

/// The fixed timestamp a download carries: 2001-09-09, nothing like "now".
fn download_mtime() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)
}

fn set_mtime(path: &Path, when: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open for mtime")
        .set_modified(when)
        .expect("set mtime");
}

/// A source with a known mtime and mode 0640, imported with `permissions`.
/// Returns (source, placed file).
async fn place_download(dir: &Path, permissions: &ImportFilePermissions) -> (PathBuf, PathBuf) {
    let source = dir.join("downloads/Release/movie.mkv");
    write_source(&source, 1000);
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o640)).expect("chmod source");
    set_mtime(&source, download_mtime());
    let target = dir.join("library/Movie (2020)/movie.mkv");
    FsFileImporter::new()
        .import_file_with_progress_and_permissions(
            &source,
            &target,
            ImportMode::HardlinkOrCopy,
            None,
            None,
            permissions,
        )
        .await
        .expect("import");
    (source, target)
}

fn mtime_unchanged(path: &Path) -> bool {
    std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|m| m == download_mtime())
}

/// fileDate: `none` keeps the file's own date.
async fn file_date_check(app: &str, dir: &Path) -> (Value, Value) {
    let file_date = media_management(app)["fileDate"].as_str().expect("fileDate").to_string();
    let (source, target) = place_download(dir, &ImportFilePermissions::default()).await;
    (
        json!({"mtime_unchanged": file_date == "none"}),
        json!({"mtime_unchanged": mtime_unchanged(&target) && mtime_unchanged(&source)}),
    )
}

/// setPermissionsLinux: off leaves the modes alone.
async fn permissions_check(app: &str, dir: &Path) -> (Value, Value) {
    let enabled = media_management(app)["setPermissionsLinux"].as_bool().expect("setPermissionsLinux");
    let off = ImportFilePermissions {
        set_permissions_linux: false,
        file_chmod: Some("600".into()),
        folder_chmod: Some("700".into()),
        chown_group: None,
    };
    let (_, target) = place_download(&dir.join("off"), &off).await;
    let mode = |p: &Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
    // Self-check: with the setting on, the same call does change the file mode.
    let on = ImportFilePermissions { set_permissions_linux: true, ..off };
    let (_, changed) = place_download(&dir.join("on"), &on).await;
    assert_eq!(mode(&changed), 0o600, "the setting on must apply the file mode");
    let folder_changed = mode(changed.parent().unwrap()) == 0o700;
    assert!(folder_changed, "the setting on must apply the folder mode");
    // A folder made without the setting, for the mode the umask gives.
    let plain = dir.join("plain");
    std::fs::create_dir_all(&plain).expect("plain folder");
    let folder = target.parent().expect("folder");
    (
        json!({"mode_unchanged": !enabled}),
        json!({"mode_unchanged": mode(&target) == 0o640 && mode(folder) == mode(&plain)}),
    )
}

async fn config_suite(name: &str, app: &str, file_date_id: &str, permissions_id: &str) {
    let Some(mut suite) = Suite::open(name) else { return };
    let tmp = tempfile::tempdir().expect("tempdir");
    if suite.wants(file_date_id) {
        let (expected, actual) = file_date_check(app, &tmp.path().join("date")).await;
        suite.check(file_date_id, expected, actual);
    }
    if suite.wants(permissions_id) {
        let (expected, actual) = permissions_check(app, &tmp.path().join("perm")).await;
        suite.check(permissions_id, expected, actual);
    }
    suite.finish();
}

#[tokio::test]
async fn son_placement_config() {
    config_suite(
        "scryer-infrastructure-workflow::parity_placement::son_placement_config",
        "sonarr",
        "SON-IMPORT-5009",
        "SON-IMPORT-5010",
    )
    .await;
}

#[tokio::test]
async fn rad_placement_config() {
    config_suite(
        "scryer-infrastructure-workflow::parity_placement::rad_placement_config",
        "radarr",
        "RAD-IMPORT-5007",
        "RAD-IMPORT-5008",
    )
    .await;
}
