//! fork (P54): test seam for the stale media-info refresh
//! (`parity_support::media_refresh`). An app on the unit tests' media-file
//! store and a scripted media analyzer: each stale file's name says what the
//! analyzer returns for it. Built only with the `parity-support` feature or
//! under cfg(test).

use super::*;

/// What the scripted analyzer returns for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// A readable video (1280 px wide).
    Video,
    /// The read finds no video stream.
    NoVideo,
    /// The read itself fails.
    Fails,
}

const OLD_WIDTH: i32 = 1920;
const NEW_WIDTH: i32 = 1280;

struct ScriptedAnalyzer {
    script: HashMap<String, Read>,
    reads: Arc<std::sync::Mutex<Vec<String>>>,
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

#[async_trait]
impl MediaAnalyzer for ScriptedAnalyzer {
    async fn analyze_file(&self, path: PathBuf) -> AppResult<MediaAnalysisOutcome> {
        let name = file_name(&path);
        self.reads.lock().unwrap().push(name.clone());
        match self.script[&name] {
            Read::Video => {
                let mut analysis = MediaFileAnalysis::default();
                analysis.details.revision = scryer_media_types::ANALYSIS_REVISION;
                analysis.video_width = Some(NEW_WIDTH);
                analysis.duration_seconds = Some(3600);
                Ok(MediaAnalysisOutcome::Valid(Box::new(analysis)))
            }
            Read::NoVideo => Ok(MediaAnalysisOutcome::NoVideo),
            Read::Fails => Err(AppError::Repository("probe read failed".into())),
        }
    }
}

/// Stale media files, each with an old media info (1920 px wide, 7200 s).
pub struct Refresh {
    app: AppUseCase,
    files: Arc<MockMediaFileRepo>,
    reads: Arc<std::sync::Mutex<Vec<String>>>,
    ids: Vec<(String, String)>,
    _dir: tempfile::TempDir,
}

impl Refresh {
    /// One stale file per `(name, what the read returns, exists on disk)`.
    pub async fn new(files: &[(&str, Read, bool)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let reads = Arc::new(std::sync::Mutex::new(Vec::new()));
        let analyzer = Arc::new(ScriptedAnalyzer {
            script: files
                .iter()
                .map(|(name, read, _)| ((*name).to_string(), *read))
                .collect(),
            reads: reads.clone(),
        });
        let repo = Arc::new(MockMediaFileRepo::default());
        let (base, admin, _) = bootstrap_with_cutoff_projection_state(
            Arc::new(StoredSettingsRepo::default()),
            Arc::new(StoredQualityProfileRepo::default()),
            repo.clone(),
        );
        let app = base.with_test_overrides(|services| services.with_media_analyzer(analyzer));
        let title = app
            .add_title(
                &admin,
                NewTitle {
                    name: "Media Info Refresh".into(),
                    facet: MediaFacet::Movie,
                    monitored: true,
                    ..Default::default()
                },
            )
            .await
            .expect("create title");
        let mut ids = Vec::new();
        for (name, _, on_disk) in files {
            let path = dir.path().join(name);
            if *on_disk {
                std::fs::write(&path, b"media fixture").unwrap();
            }
            let id = repo
                .insert_media_file(&InsertMediaFileInput {
                    title_id: title.id.clone(),
                    file_path: path.to_string_lossy().into_owned(),
                    size_bytes: 13,
                    ..Default::default()
                })
                .await
                .unwrap();
            ids.push(((*name).to_string(), id));
        }
        {
            let mut rows = repo.store.lock().await;
            for row in rows.iter_mut() {
                row.scan_status = "scanned".into();
                row.analysis_details.revision = scryer_media_types::ANALYSIS_REVISION - 1;
                row.duration_seconds = Some(7200);
                row.video_width = Some(OLD_WIDTH);
            }
        }
        *repo.pending_analysis_ids.lock().await = ids.iter().map(|(_, id)| id.clone()).collect();
        Self {
            app,
            files: repo,
            reads,
            ids,
            _dir: dir,
        }
    }

    /// One pass of the stale media-info refresh.
    pub async fn run(&self) {
        self.app
            .refresh_stale_media_analysis("fixture-library")
            .await
            .expect("refresh");
    }

    /// Names of the files the analyzer was asked to read, in order.
    pub fn reads(&self) -> Vec<String> {
        self.reads.lock().unwrap().clone()
    }

    /// Names of the files whose stored media info was replaced by a read.
    pub async fn saved(&self) -> Vec<String> {
        let rows = self.files.store.lock().await;
        self.ids
            .iter()
            .filter(|(_, id)| {
                rows.iter()
                    .any(|row| row.id == *id && row.video_width == Some(NEW_WIDTH))
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether the file still has the media info it had before the pass.
    pub async fn kept_old_media_info(&self, name: &str) -> bool {
        let id = &self.ids.iter().find(|(n, _)| n == name).unwrap().1;
        let rows = self.files.store.lock().await;
        rows.iter().any(|row| {
            row.id == *id && row.video_width == Some(OLD_WIDTH) && row.duration_seconds == Some(7200)
        })
    }
}
