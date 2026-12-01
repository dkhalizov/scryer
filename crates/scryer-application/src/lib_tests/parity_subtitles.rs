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
