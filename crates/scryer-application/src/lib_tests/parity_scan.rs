//! fork (P54): test seam for the title-scan folder and monitoring cases
//! (`parity_support::scan`). An app on the unit tests' scan fixtures (a
//! scanner double that lists the files the test names, in-memory stores, a
//! temporary library root). Built only with the `parity-support` feature or
//! under cfg(test).

use super::*;

use std::path::PathBuf;

pub struct Scan {
    app: AppUseCase,
    user: User,
    facet: MediaFacet,
    root: PathBuf,
    scanner: Arc<MutableLibraryScanner>,
    titles: Arc<MockTitleRepo>,
    _tmp: tempfile::TempDir,
}

impl Scan {
    /// A library of `facet` (movie or series) whose root is an empty temp dir.
    pub async fn new(facet: MediaFacet) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();
        let settings = Arc::new(StoredSettingsRepo::default());
        settings
            .set_value(
                SETTINGS_SCOPE_MEDIA,
                if facet == MediaFacet::Movie {
                    "movies.path"
                } else {
                    "series.path"
                },
                root.to_string_lossy().as_ref(),
            )
            .await;
        let scanner = Arc::new(MutableLibraryScanner::default());
        let (app, user, titles) = bootstrap_with_scan_unmatched_and_metadata_tracking_and_titles(
            settings,
            scanner.clone(),
            Arc::new(TrackingLibraryScanUnmatchedItemRepo::default()),
            Arc::new(EmptySearchMetadataGateway),
        );
        app.services
            .catalog
            .libraries
            .set_app_permission_mask_for_user(&user.id, user.authorization.app)
            .await
            .expect("persist fixture administrator permissions");
        app.reconcile_default_library_roots()
            .await
            .expect("reconcile library root");
        Self {
            app,
            user,
            facet,
            root,
            scanner,
            titles,
            _tmp: tmp,
        }
    }

    /// A monitored title. With `folder` its stored folder is `<root>/<folder>`
    /// (created on disk when `create`); without, no folder is recorded.
    pub async fn add_title(&self, name: &str, folder: Option<&str>, create: bool) -> String {
        let title = self
            .app
            .add_title(
                &self.user,
                NewTitle {
                    name: name.to_string(),
                    facet: self.facet.clone(),
                    monitored: true,
                    year: Some(2026),
                    ..Default::default()
                },
            )
            .await
            .expect("create title");
        if let Some(folder) = folder {
            let path = self.root.join(folder);
            if create {
                std::fs::create_dir_all(&path).expect("create title folder");
            }
            self.app
                .services
                .catalog
                .titles
                .set_folder_path(&title.id, path.to_string_lossy().as_ref())
                .await
                .expect("set title folder path");
        }
        title.id
    }

    /// A sibling folder in the root, as another title's.
    pub fn add_other_folder(&self, name: &str) {
        std::fs::create_dir_all(self.root.join(name)).expect("create other folder");
    }

    /// Names of the directories directly under the root.
    pub fn root_dirs(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.root)
            .expect("read root")
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    pub fn folder_exists(&self, folder: &str) -> bool {
        self.root.join(folder).is_dir()
    }

    /// The one-off title scan; the error as text.
    pub async fn scan_title(&self, title_id: &str) -> Result<(), String> {
        self.app
            .scan_title_library(&self.user, title_id)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Gives the title fresh metadata, as a finished refresh leaves it.
    pub async fn mark_hydrated(&self, title_id: &str) {
        let title = self
            .app
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await
            .expect("load title")
            .expect("title");
        let language = self.app.resolve_metadata_language_for_title(&title).await;
        let mut store = self.titles.store.lock().await;
        let stored = store
            .iter_mut()
            .find(|candidate| candidate.id == title_id)
            .expect("stored title");
        stored.metadata_fetched_at = Some(Utc::now());
        stored.metadata_language = Some(language);
    }

    /// The scheduled library refresh (metadata, then the folders); the error
    /// as text.
    pub async fn background_refresh(&self) -> Result<(), String> {
        self.app
            .background_library_refresh_with_tracking(
                &self.user,
                self.facet.clone(),
                "parity-refresh",
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Writes `<root>/<folder>/<file>`, untracked, and lists it.
    pub async fn drop_file(&self, folder: &str, file: &str) {
        let path = self.root.join(folder).join(file);
        std::fs::write(&path, vec![0_u8; 128]).expect("write file");
        self.set_listed_files(&[path]).await;
    }

    /// Writes `<root>/<folder>/<file>` and tracks it as the movie's file.
    pub async fn add_movie_file(&self, title_id: &str, folder: &str, file: &str) -> PathBuf {
        let path = self.root.join(folder).join(file);
        std::fs::create_dir_all(path.parent().unwrap()).expect("create movie folder");
        std::fs::write(&path, b"movie").expect("write movie file");
        self.app
            .services
            .library
            .media_files
            .insert_media_file(&InsertMediaFileInput {
                title_id: title_id.to_string(),
                file_path: path.to_string_lossy().to_string(),
                size_bytes: 5,
                quality_label: Some("1080p".to_string()),
                ..Default::default()
            })
            .await
            .expect("track movie file");
        path
    }

    /// Season 1 with episodes `1..=count`, each with a file
    /// `<root>/<folder>/Parity Series - 1x0N - Episode WEBDL-1080p.mkv`; the
    /// scanner lists them and one title scan tracks and links them. Returns
    /// the episode ids and file paths, in order.
    pub async fn add_season_with_files(
        &self,
        title_id: &str,
        folder: &str,
        count: i32,
    ) -> (Vec<String>, Vec<PathBuf>) {
        let season = self
            .app
            .create_collection(
                &self.user,
                title_id.to_string(),
                "season".into(),
                "1".to_string(),
                None,
                None,
                None,
                None,
            )
            .await
            .expect("create season");
        let mut episodes = Vec::new();
        let mut paths = Vec::new();
        for number in 1..=count {
            episodes.push(
                self.app
                    .create_episode(
                        &self.user,
                        title_id.to_string(),
                        Some(season.id.clone()),
                        "standard".into(),
                        Some(number.to_string()),
                        Some("1".to_string()),
                        None,
                        Some(format!("Episode {number}")),
                        Some("2026-01-01".to_string()),
                        None,
                        false,
                        false,
                    )
                    .await
                    .expect("create episode")
                    .id,
            );
            let path = self
                .root
                .join(folder)
                .join(format!("Parity Series - 1x0{number} - Episode WEBDL-1080p.mkv"));
            std::fs::create_dir_all(path.parent().unwrap()).expect("create series folder");
            std::fs::write(&path, vec![0_u8; 128]).expect("write episode file");
            paths.push(path);
        }
        self.set_listed_files(&paths).await;
        (episodes, paths)
    }

    /// The files the scanner lists from now on.
    pub async fn set_listed_files(&self, paths: &[PathBuf]) {
        self.scanner
            .set_library_files(build_test_library_files(
                &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
            ))
            .await;
    }

    /// Deletes the file from disk, as an external change.
    pub fn remove_file(&self, path: &std::path::Path) {
        std::fs::remove_file(path).expect("remove file externally");
    }

    pub async fn title_monitored(&self, title_id: &str) -> Option<bool> {
        self.app
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await
            .ok()
            .flatten()
            .map(|title| title.monitored)
    }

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

    /// Tracked media file rows of the title.
    pub async fn tracked_files(&self, title_id: &str) -> usize {
        self.app
            .services
            .library
            .media_files
            .list_media_files_for_title(title_id)
            .await
            .map(|files| files.len())
            .unwrap_or(0)
    }

    // fork (P115)
    /// `<root>/<folder>/<file>`.
    pub fn path(&self, folder: &str, file: &str) -> PathBuf {
        self.root.join(folder).join(file)
    }

    /// The path of every tracked media file of the title, one per file row
    /// (the listing has one per episode link).
    pub async fn tracked_paths(&self, title_id: &str) -> Vec<PathBuf> {
        let files = self
            .app
            .services
            .library
            .media_files
            .list_media_files_for_title(title_id)
            .await
            .expect("list media files");
        let by_id: std::collections::BTreeMap<_, _> =
            files.into_iter().map(|file| (file.id, PathBuf::from(file.file_path))).collect();
        by_id.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // fork (P58): SON-SCAN-5005 pins the plain loss; this pins Sonarr's
    // EpisodeFileAddedEvent exception: a file renamed on disk between scans
    // leaves a stale row and a new file for the same episode in one scan,
    // and the episode stays monitored.
    #[tokio::test]
    async fn episode_whose_file_was_renamed_stays_monitored() {
        let scan = Scan::new(MediaFacet::Series).await;
        let title = scan.add_title("Parity Series", Some("Parity Series"), true).await;
        let (episodes, paths) = scan.add_season_with_files(&title, "Parity Series", 2).await;
        scan.scan_title(&title).await.expect("first scan");
        assert_eq!(scan.tracked_files(&title).await, 2);

        let renamed = paths[0].with_file_name("Parity Series - 1x01 - Renamed WEBDL-1080p.mkv");
        std::fs::rename(&paths[0], &renamed).expect("rename episode file");
        std::fs::remove_file(&paths[1]).expect("remove episode file");
        scan.set_listed_files(&[renamed]).await;
        scan.scan_title(&title).await.expect("second scan");

        assert_eq!(scan.tracked_files(&title).await, 1);
        assert_eq!(scan.episode_monitored(&episodes[0]).await, Some(true));
        assert_eq!(scan.episode_monitored(&episodes[1]).await, Some(false));
    }
}
