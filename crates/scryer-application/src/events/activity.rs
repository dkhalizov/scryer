use chrono::{DateTime, Utc};
use scryer_domain::DomainEventActorKind;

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
