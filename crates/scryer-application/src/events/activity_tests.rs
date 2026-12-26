use super::*;

// ── enum string mappings ──────────────────────────────────────────────────────

#[test]
fn activity_kind_as_str_all_variants() {
    assert_eq!(ActivityKind::SettingSaved.as_str(), "setting_saved");
    assert_eq!(ActivityKind::MovieFetched.as_str(), "movie_fetched");
    assert_eq!(ActivityKind::TitleAdded.as_str(), "title_added");
    assert_eq!(ActivityKind::TitleUpdated.as_str(), "title_updated");
    assert_eq!(
        ActivityKind::MetadataHydrationStarted.as_str(),
        "metadata_hydration_started"
    );
    assert_eq!(
        ActivityKind::MetadataHydrationCompleted.as_str(),
        "metadata_hydration_completed"
    );
    assert_eq!(
        ActivityKind::MetadataHydrationFailed.as_str(),
        "metadata_hydration_failed"
    );
    assert_eq!(ActivityKind::MovieDownloaded.as_str(), "movie_downloaded");
    assert_eq!(
        ActivityKind::SeriesEpisodeImported.as_str(),
        "series_episode_imported"
    );
    assert_eq!(
        ActivityKind::AcquisitionSearchCompleted.as_str(),
        "acquisition_search_completed"
    );
    assert_eq!(
        ActivityKind::AcquisitionCandidateAccepted.as_str(),
        "acquisition_candidate_accepted"
    );
    assert_eq!(
        ActivityKind::AcquisitionCandidateRejected.as_str(),
        "acquisition_candidate_rejected"
    );
    assert_eq!(
        ActivityKind::AcquisitionDownloadFailed.as_str(),
        "acquisition_download_failed"
    );
    assert_eq!(ActivityKind::FileAnalyzed.as_str(), "file_analyzed");
    assert_eq!(ActivityKind::SystemNotice.as_str(), "system_notice");
}

#[test]
fn activity_severity_as_str_all_variants() {
    assert_eq!(ActivitySeverity::Info.as_str(), "info");
    assert_eq!(ActivitySeverity::Success.as_str(), "success");
    assert_eq!(ActivitySeverity::Warning.as_str(), "warning");
    assert_eq!(ActivitySeverity::Error.as_str(), "error");
}

#[test]
fn activity_channel_as_str_all_variants() {
    assert_eq!(ActivityChannel::WebUi.as_str(), "web_ui");
    assert_eq!(ActivityChannel::Toast.as_str(), "toast");
}
