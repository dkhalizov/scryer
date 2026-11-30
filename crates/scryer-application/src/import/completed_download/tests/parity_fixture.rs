//! fork (P53): test seam. The public face of this module's fixture for the
//! integration tests in tests/, reached as
//! `scryer_application::parity_support::completed_download`. Built only with
//! the `parity-support` feature or under cfg(test).

use super::*;

/// An app on this fixture's in-memory repositories: `titles`, `collections`
/// and `episodes` as the catalogue, a download client that serves
/// `completed`, and `submissions` as the grab-history rows.
pub fn app(
    titles: Vec<Title>,
    collections: Vec<Collection>,
    episodes: Vec<Episode>,
    completed: Vec<CompletedDownload>,
    submissions: Vec<(DownloadSubmission, DownloadSubmissionIdentity)>,
) -> AppUseCase {
    build_app_with_download_client_configs_and_submissions(
        titles,
        collections,
        episodes,
        vec![],
        Arc::new(TestDownloadClient {
            completed_downloads: Arc::new(Mutex::new(completed)),
            ..TestDownloadClient::default()
        }),
        Arc::new(NullDownloadClientConfigRepository),
        Arc::new(TestDownloadSubmissionRepo {
            rows: Arc::new(Mutex::new(submissions)),
            ..TestDownloadSubmissionRepo::default()
        }),
    )
}

/// A title rooted at `/data/test`.
pub fn title(id: &str, name: &str, facet: MediaFacet) -> Title {
    build_title(id, name, facet)
}

/// A season collection of `title_id`.
pub fn collection(id: &str, title_id: &str, season: &str) -> Collection {
    build_collection(id, title_id, season)
}

/// An episode of `collection_id`.
pub fn episode(
    id: &str,
    title_id: &str,
    collection_id: &str,
    season_number: &str,
    episode_number: &str,
) -> Episode {
    build_episode(
        id,
        title_id,
        collection_id,
        season_number,
        episode_number,
        None,
    )
}

/// A Scryer-origin tracked download on client `client-1` (item `dl-1`):
/// state Downloading, client state Completed, matched by submission.
pub fn tracked_download(title_id: &str, facet: &str, release_title: &str) -> TrackedDownload {
    build_tracked_download(title_id, facet, release_title)
}

/// The client's completed-download record for item `dl-1` on `client-1`.
pub fn completed_download(name: &str, dest_dir: &str, category: Option<&str>) -> CompletedDownload {
    build_completed_download(name, dest_dir, category)
}
