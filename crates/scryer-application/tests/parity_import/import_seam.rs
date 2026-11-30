//! fork (P53): smoke test for the parity-support seam. Builds an AppUseCase on
//! the completed-download fixture and runs `check` on a tracked download, the
//! scenario of the unit test `tracked_submission_bypasses_unknown_category`
//! (src/import/completed_download/tests/category_admission.rs).

use scryer_application::parity_support::{check, completed_download as fixture};
use scryer_domain::{MediaFacet, TrackedDownloadState};

#[test]
fn parity_support_seam_checks_a_completed_download() {
    let dir = tempfile::tempdir().expect("temp dir");
    let release = "Paper.Lantern.2012.1080p.WEB-DL";
    std::fs::write(dir.path().join(format!("{release}.mkv")), b"video").expect("fixture video");
    let mut completed = fixture::completed_download(
        "label",
        dir.path().to_string_lossy().as_ref(),
        Some("unrelated"),
    );
    completed.release_name = Some(release.to_string());
    let app = fixture::app(
        vec![fixture::title(
            "title-1",
            "Paper Lantern",
            MediaFacet::Movie,
        )],
        vec![],
        vec![],
        vec![completed],
        vec![],
    );
    let mut tracked = fixture::tracked_download("title-1", "movie", release);
    tracked.client_item.category = Some("unrelated".to_string());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(check(&app, &mut tracked));

    assert_eq!(tracked.state, TrackedDownloadState::ImportPending);
    assert_eq!(tracked.import_hold, None);
}
