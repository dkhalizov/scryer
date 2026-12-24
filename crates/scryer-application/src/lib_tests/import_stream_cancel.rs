use super::*;
use crate::location::verify::import_staging_path;

/// Stops at its queued point, or, when `stages`, places like the copy lane:
/// it leaves that point and writes its staged name. Then waits for a cancel.
struct StagingImporter {
    stages: bool,
    reached: tokio::sync::mpsc::UnboundedSender<()>,
}

#[async_trait]
impl FileImporter for StagingImporter {
    async fn snapshot_import_source(
        &self,
        _source: &Path,
    ) -> AppResult<scryer_domain::ImportSourceSnapshot> {
        Err(AppError::Repository("not used".into()))
    }

    async fn import_file(
        &self,
        _source: &Path,
        _dest: &Path,
        _mode: scryer_domain::ImportMode,
        _expected_source: Option<&scryer_domain::ImportSourceSnapshot>,
    ) -> AppResult<scryer_domain::ImportFileResult> {
        Err(AppError::Repository("not used".into()))
    }

    async fn remove_import_source_after_verified_import(
        &self,
        _guard: scryer_domain::ImportSourceCleanupGuard,
        _dest: &Path,
    ) -> AppResult<()> {
        Err(AppError::Repository("not used".into()))
    }

    async fn import_file_verified_with_execution_context(
        &self,
        _source: &Path,
        dest: &Path,
        _mode: scryer_domain::ImportMode,
        _expected_source: Option<&scryer_domain::ImportSourceSnapshot>,
        _progress: Option<crate::ImportFileTransferProgressSender>,
        _permissions: &crate::ImportFilePermissions,
        context: &crate::ImportFileExecutionContext,
        _depth: scryer_domain::VerificationDepth,
    ) -> AppResult<scryer_domain::ImportFileResult> {
        if self.stages {
            context.mark_active_import_placing().await;
            context.mark_active_import_copying().await;
            std::fs::write(import_staging_path(dest), b"partial copy").unwrap();
        }
        self.reached.send(()).unwrap();
        context
            .cancellation_token()
            .expect("an import stream carries its cancellation")
            .cancelled()
            .await;
        Err(AppError::Canceled("import cancelled".into()))
    }
}

/// Cancels one import whose destination already has a file at its staged
/// name, and returns what that name holds afterwards.
async fn staged_name_after_cancel(stages: bool) -> Option<Vec<u8>> {
    let (reached, mut reached_rx) = tokio::sync::mpsc::unbounded_channel();
    let app = bootstrap_media_request_app()
        .app
        .with_test_overrides(|services| {
            services.with_file_importer(Arc::new(StagingImporter { stages, reached }))
        });
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("source.mkv");
    let dest = folder.path().join("Synthetic Feature.mkv");
    let staged = import_staging_path(&dest);
    std::fs::write(&staged, b"not this stream's").unwrap();

    let ownership = crate::import_workflow::ImportDestinationOwnership::title();
    let import = crate::import_workflow::import_file_with_record_progress(
        &app,
        "import-synthetic",
        "library-synthetic",
        &MediaFacet::Movie,
        &ownership,
        &source,
        &dest,
        scryer_domain::ImportMode::HardlinkOrCopy,
        None,
        None,
    );
    let cancel = async {
        reached_rx.recv().await.expect("the importer runs");
        let streams = &app.runtime.imports.active_streams;
        let id = streams.snapshot().await.remove(0).id;
        streams
            .request_cancel(&id)
            .await
            .expect("the stream is cancellable");
    };
    let (result, ()) = within_deadline("the cancelled import to end", async {
        tokio::join!(import, cancel)
    })
    .await;
    assert!(matches!(result, Err(AppError::Canceled(_))));
    std::fs::read(&staged).ok()
}

#[tokio::test]
async fn a_stream_cancelled_while_queued_leaves_the_staged_name_alone() {
    assert_eq!(
        staged_name_after_cancel(false).await.as_deref(),
        Some(b"not this stream's".as_slice())
    );
}

#[tokio::test]
async fn a_stream_cancelled_while_copying_clears_its_staged_name() {
    assert_eq!(staged_name_after_cancel(true).await, None);
}
