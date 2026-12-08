//! fork (P54): test seam for the shipped subtitle defaults
//! (`parity_support::subtitles`). The values `subtitle_settings` returns on an
//! install where no subtitle setting row was ever written.

use super::*;

/// The shipped defaults of the settings the parity net compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShippedSubtitleDefaults {
    pub enabled: bool,
    pub auto_download_on_import: bool,
    pub search_interval_hours: i32,
    pub sync_enabled: bool,
}

/// Reads the subtitle settings on an app whose settings store is empty.
pub async fn shipped_subtitle_defaults() -> ShippedSubtitleDefaults {
    let (app, _user) = bootstrap();
    let settings = app
        .subtitle_settings()
        .await
        .expect("read default subtitle settings");
    ShippedSubtitleDefaults {
        enabled: settings.enabled,
        auto_download_on_import: settings.auto_download_on_import,
        search_interval_hours: settings.search_interval_hours,
        sync_enabled: settings.sync_enabled,
    }
}

/// fork (P71): the scenario of the lib test
/// `subtitle_permissions::a_subtitle_upgrade_on_another_path_deletes_the_replaced_file_and_row`
/// (BAZ-SUBTITLES-0068), as `(movie rows, score, new path is .en.srt, new file
/// exists, replaced file exists)`.
pub async fn subtitle_upgrade_on_another_path() -> (usize, Option<i32>, bool, bool, bool) {
    let outcome = super::subtitle_permissions::run_subtitle_upgrade_on_another_path().await;
    (
        outcome.movie_rows,
        outcome.score,
        outcome.new_path_is_en_srt,
        outcome.new_file_exists,
        outcome.replaced_file_exists,
    )
}
