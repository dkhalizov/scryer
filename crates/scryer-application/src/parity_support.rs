//! fork (P53): test seam. Built only with the `parity-support` feature, which
//! only this crate's own dev-dependency turns on, so it never reaches a
//! release build. Lets the integration tests in tests/ build an AppUseCase on
//! in-memory repositories (notes/10-patch-ledger.md P53).
//!
//! - [`completed_download`]: the completed-download fixture (titles, a client
//!   serving completed downloads, grab-history rows) for `check` / `import`.
//! - [`bootstrap`], [`bootstrap_import_tracking_spy`]: the unit tests' app.
//! - [`app_from_builder`] + the `Null*` ports: assemble your own app.
//! - [`RecordingFileImporter`]: records `import_file` calls (import-2).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{
    AppResult, AppServicesBuilder, AppUseCase, FacetRegistry, FileImporter, JwtAuthConfig,
    MovieFacetHandler, SeriesFacetHandler,
};
use scryer_domain::{
    ImportFileResult, ImportMode, ImportSourceCleanupGuard, ImportSourceSnapshot, MediaFacet, User,
};

pub use crate::import::completed_download::tests::parity_fixture as completed_download;
pub use crate::import::completed_download::{check, import};
pub use crate::import::workflow::{parity_pack_vouches_for_files, parity_planned_sidecars};
pub use crate::null_repositories::test_nulls::*;

/// The app the crate's unit tests use (lib_tests bootstrap): mock repos, a
/// stub download client, 4k and 1080p profiles, and its admin user.
pub fn bootstrap() -> (AppUseCase, User) {
    crate::lib_tests::bootstrap()
}

/// [`bootstrap`] with the download client and submission store watched.
pub fn bootstrap_import_tracking_spy() -> (AppUseCase, User, ImportTrackingSpy) {
    let (app, user, spy) = crate::lib_tests::bootstrap_import_tracking_spy();
    (app, user, ImportTrackingSpy(spy))
}

pub struct ImportTrackingSpy(crate::lib_tests::ImportTrackingSpy);

impl ImportTrackingSpy {
    /// Panics if anything deleted, paused or submitted a download, or queued
    /// a submission cleanup.
    pub async fn assert_untouched(&self) {
        self.0.assert_untouched().await;
    }
}

/// Finish a partial `AppServices::builder(..)` (ports not set stay
/// placeholders) into an app with the production facet registry.
pub fn app_from_builder(builder: AppServicesBuilder) -> AppUseCase {
    let mut registry = FacetRegistry::new();
    registry.register(Arc::new(MovieFacetHandler));
    registry.register(Arc::new(SeriesFacetHandler::new(MediaFacet::Series)));
    registry.register(Arc::new(SeriesFacetHandler::new(MediaFacet::Anime)));
    AppUseCase::new(
        builder.build_partial_for_tests(),
        JwtAuthConfig {
            issuer: "scryer-parity".to_string(),
            jwt_signing_salt: "parity-salt".to_string(),
        },
        Arc::new(registry),
    )
}

/// One `import_file` call: source, destination, mode.
pub type ImportCall = (PathBuf, PathBuf, ImportMode);

/// A file importer that hardlinks or copies like the unit tests' importer and
/// records every `import_file` call. Plug it in with
/// `app.with_test_overrides(|b| b.with_file_importer(Arc::new(rec.clone())))`
/// (`scryer_application::testing::AppUseCaseTestExt`).
#[derive(Clone, Default)]
pub struct RecordingFileImporter {
    calls: Arc<Mutex<Vec<ImportCall>>>,
}

impl RecordingFileImporter {
    pub fn calls(&self) -> Vec<ImportCall> {
        self.calls.lock().expect("calls lock").clone()
    }
}

#[async_trait::async_trait]
impl FileImporter for RecordingFileImporter {
    async fn snapshot_import_source(&self, source: &Path) -> AppResult<ImportSourceSnapshot> {
        crate::lib_tests::CopyingFileImporter
            .snapshot_import_source(source)
            .await
    }

    async fn import_file(
        &self,
        source: &Path,
        dest: &Path,
        mode: ImportMode,
        expected_source: Option<&ImportSourceSnapshot>,
    ) -> AppResult<ImportFileResult> {
        self.calls.lock().expect("calls lock").push((
            source.to_path_buf(),
            dest.to_path_buf(),
            mode,
        ));
        crate::lib_tests::CopyingFileImporter
            .import_file(source, dest, mode, expected_source)
            .await
    }

    async fn remove_import_source_after_verified_import(
        &self,
        guard: ImportSourceCleanupGuard,
        final_dest_path: &Path,
    ) -> AppResult<()> {
        crate::lib_tests::CopyingFileImporter
            .remove_import_source_after_verified_import(guard, final_dest_path)
            .await
    }
}

/// The quality-profile delete guard's fixture (P54).
pub mod profile_delete {
    pub use crate::lib_tests::parity_profile_delete::{Fixture, fixture};
}

/// The maintenance deletion and fail-closed fixture (P54).
pub mod maintenance {
    pub use crate::lib_tests::parity_maintenance::{Action, CandidateEnd, Fixture, Handled};
}

/// The title-scan folder and monitoring fixture (P54).
pub mod scan {
    pub use crate::lib_tests::parity_scan::Scan;
}

/// The shipped subtitle setting defaults (P54).
pub mod subtitles {
    pub use crate::lib_tests::parity_subtitles::{
        ShippedSubtitleDefaults, shipped_subtitle_defaults, subtitle_upgrade_on_another_path,
    };
}

/// The stale media-info refresh fixture (P54).
pub mod media_refresh {
    pub use crate::lib_tests::parity_media_refresh::{Read, Refresh};
}

/// The request lifecycle and watchlist fixture (P54).
pub mod requests {
    pub use crate::lib_tests::parity_requests::{
        Fixture, LibrarySeason, fixture, is_personal_list_origin, watchlist_sync,
    };
}

/// Monitoring and the indexer backoff in the grab lanes (P116).
pub mod decision {
    pub use crate::lib_tests::parity_decision::{
        Delayed, Library, delayed_release, operator_search_grabs, rss_grabs, wanted_search_targets,
    };
}
