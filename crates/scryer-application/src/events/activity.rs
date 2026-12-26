use chrono::{DateTime, Utc};
use scryer_domain::DomainEventActorKind;

use crate::Id;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ActivityKind {
    SettingSaved,
    MovieFetched,
    TitleAdded,
    TitleUpdated,
    MetadataHydrationStarted,
    MetadataHydrationCompleted,
    MetadataHydrationFailed,
    MovieDownloaded,
    SeriesEpisodeImported,
    AcquisitionSearchCompleted,
    AcquisitionCandidateAccepted,
    AcquisitionCandidateRejected,
    AcquisitionDownloadFailed,
    PostProcessingCompleted,
    FileAnalyzed,
    FileUpgraded,
    ImportRejected,
    SubtitleDownloaded,
    SubtitleSearchFailed,
    #[default]
    SystemNotice,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ActivitySeverity {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityChannel {
    WebUi,
    Toast,
}

impl ActivityChannel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WebUi => "web_ui",
            Self::Toast => "toast",
        }
    }
}

impl ActivitySeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

impl ActivityKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SettingSaved => "setting_saved",
            Self::MovieFetched => "movie_fetched",
            Self::TitleAdded => "title_added",
            Self::TitleUpdated => "title_updated",
            Self::MetadataHydrationStarted => "metadata_hydration_started",
            Self::MetadataHydrationCompleted => "metadata_hydration_completed",
            Self::MetadataHydrationFailed => "metadata_hydration_failed",
            Self::MovieDownloaded => "movie_downloaded",
            Self::SeriesEpisodeImported => "series_episode_imported",
            Self::AcquisitionSearchCompleted => "acquisition_search_completed",
            Self::AcquisitionCandidateAccepted => "acquisition_candidate_accepted",
            Self::AcquisitionCandidateRejected => "acquisition_candidate_rejected",
            Self::AcquisitionDownloadFailed => "acquisition_download_failed",
            Self::PostProcessingCompleted => "post_processing_completed",
            Self::FileAnalyzed => "file_analyzed",
            Self::FileUpgraded => "file_upgraded",
            Self::ImportRejected => "import_rejected",
            Self::SubtitleDownloaded => "subtitle_downloaded",
            Self::SubtitleSearchFailed => "subtitle_search_failed",
            Self::SystemNotice => "system_notice",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationMediaUpdate {
    pub path: String,
    pub update_type: &'static str,
}

impl NotificationMediaUpdate {
    pub fn created(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            update_type: "created",
        }
    }

    pub fn deleted(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            update_type: "deleted",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivityEvent {
    pub id: String,
    pub kind: ActivityKind,
    pub severity: ActivitySeverity,
    pub channels: Vec<ActivityChannel>,
    pub actor_kind: DomainEventActorKind,
    pub actor_user_id: Option<String>,
    pub actor_display_name: String,
    pub title_id: Option<String>,
    pub facet: Option<String>,
    pub episode_ids: Vec<String>,
    pub message: String,
    pub occurred_at: DateTime<Utc>,
}

impl ActivityEvent {
    pub fn new(
        kind: ActivityKind,
        actor_user_id: Option<String>,
        title_id: Option<String>,
        message: String,
        severity: ActivitySeverity,
        channels: Vec<ActivityChannel>,
    ) -> Self {
        let actor_kind = if actor_user_id.is_some() {
            DomainEventActorKind::User
        } else {
            DomainEventActorKind::System
        };
        let actor_display_name = actor_user_id
            .as_deref()
            .filter(|user_id| !user_id.trim().is_empty())
            .unwrap_or("System")
            .to_string();
        Self {
            id: Id::new().0,
            kind,
            severity,
            channels,
            actor_kind,
            actor_user_id,
            actor_display_name,
            title_id,
            facet: None,
            episode_ids: Vec::new(),
            message,
            occurred_at: Utc::now(),
        }
    }

    pub fn with_default_channels(
        kind: ActivityKind,
        actor_user_id: Option<String>,
        title_id: Option<String>,
        message: String,
    ) -> Self {
        Self::new(
            kind,
            actor_user_id,
            title_id,
            message,
            ActivitySeverity::Info,
            vec![ActivityChannel::WebUi],
        )
    }

    pub fn with_facet(mut self, facet: String) -> Self {
        self.facet = Some(facet);
        self
    }
}

#[cfg(test)]
#[path = "activity_tests.rs"]
mod activity_tests;
