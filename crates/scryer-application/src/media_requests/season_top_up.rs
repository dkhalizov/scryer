//! fork (P69): a series request on a title the library already holds asks for
//! more seasons of it (Seerr MediaRequest.ts:400-440, sonarr.ts:214-268).
//!
//! Submission narrows the request to the seasons still missing and stores it
//! as an `advanced` request for just those; approval monitors exactly those
//! seasons on the existing title and searches it. The title's other seasons,
//! its monitor type, profile and tags stay as they are.
//!
//! Seerr counts a season requestable while its status is UNKNOWN or DELETED.
//! Scryer keeps no season status, so a season is taken as held (Seerr's
//! PROCESSING or [PARTIALLY_]AVAILABLE) while the title is monitored and the
//! season or one of its episodes is, or while one of its episodes has a file.
//! A season the title's metadata does not list cannot be monitored and is not
//! requestable. A request that did not come from a person (a list) also skips
//! the seasons Scryer's own maintenance removed (D116 library safety; Seerr
//! re-requests DELETED seasons, a D75(3) divergence).

use std::collections::{BTreeSet, HashSet};

use scryer_domain::{
    Collection, CollectionType, Episode, ExternalId, MONITOR_TYPE_ADVANCED,
    MaintenanceCandidateState, MediaFacet, MediaRequest, MediaRequestOrigin, MonitorSelection,
    Title, User,
};

use crate::maintenance_rules::MaintenanceActionKind;
use crate::ports::{MaintenanceCandidateQuery, MediaRequestResolution};
use crate::{AppError, AppResult, AppUseCase};

/// The season a collection stands for; `None` for movies and arcs.
fn collection_season(collection: &Collection) -> Option<i32> {
    match collection.collection_type {
        CollectionType::Specials => Some(0),
        CollectionType::Season => collection.collection_index.trim().parse().ok(),
        _ => None,
    }
}

fn episode_season(episode: &Episode) -> Option<i32> {
    episode
        .season_number
        .as_deref()
        .and_then(|value| value.trim().parse().ok())
}

/// Whether a maintenance action of this stored kind removes media. Unknown
/// kinds (an action sequence, a newer build's action) count as removals: the
/// list then leaves the season alone rather than fetch it back.
fn maintenance_kind_removes_media(kind: &str) -> bool {
    !matches!(
        MaintenanceActionKind::parse_wire_str(kind),
        Some(
            MaintenanceActionKind::DoNothing
                | MaintenanceActionKind::ChangeQualityProfileAndSearchIfChanged
                | MaintenanceActionKind::AddTags
                | MaintenanceActionKind::RemoveTags
        )
    )
}

impl AppUseCase {
    /// The library title confirmed ids name, if any. Ids naming two titles
    /// are refused, as approval refuses them.
    pub(crate) async fn request_library_title(
        &self,
        library_id: &str,
        facet: &MediaFacet,
        external_ids: &[ExternalId],
    ) -> AppResult<Option<Title>> {
        let mut found: Option<Title> = None;
        for id in external_ids {
            let Some(title) = self
                .services
                .catalog
                .titles
                .find_by_external_id_in_library_and_facet(
                    library_id,
                    facet.clone(),
                    &id.source,
                    &id.value,
                )
                .await?
            else {
                continue;
            };
            if found.as_ref().is_some_and(|found| found.id != title.id) {
                return Err(AppError::validation_refused(
                    crate::error_reasons::media_requests::EXTERNAL_IDS_MAP_MULTIPLE_TITLES,
                    "external ids map to multiple titles",
                ));
            }
            found = Some(title);
        }
        Ok(found)
    }

    /// The seasons of `title` a request may still ask for, sorted. `wanted`
    /// names seasons; `None` is Seerr's "all": every season but specials that
    /// has episodes (MediaRequest.ts:384-388).
    pub(crate) async fn requestable_series_seasons(
        &self,
        title: &Title,
        wanted: Option<&[i32]>,
        skip_maintenance_removed: bool,
    ) -> AppResult<Vec<i32>> {
        let shows = &self.services.catalog.shows;
        let collections = shows.list_collections_for_title(&title.id).await?;
        let episodes = shows.list_episodes_for_title(&title.id).await?;
        let episode_ids: Vec<String> = episodes.iter().map(|episode| episode.id.clone()).collect();
        let with_files: HashSet<String> = if episode_ids.is_empty() {
            HashSet::new()
        } else {
            self.services
                .library
                .media_files
                .list_live_media_files_for_episode_ids(&title.id, &episode_ids)
                .await?
                .into_iter()
                .flat_map(|file| file.episode_ids)
                .collect()
        };
        let removed = if skip_maintenance_removed {
            self.maintenance_removed_seasons(title, &collections, &episodes)
                .await?
        } else {
            HashSet::new()
        };
        let mut seasons = BTreeSet::new();
        for collection in &collections {
            let Some(season) = collection_season(collection) else {
                continue;
            };
            let in_season = |episode: &&Episode| {
                episode.collection_id.as_deref() == Some(collection.id.as_str())
                    || (episode.collection_id.is_none() && episode_season(episode) == Some(season))
            };
            let asked = match wanted {
                Some(wanted) => wanted.contains(&season),
                None => season != 0 && episodes.iter().any(|episode| in_season(&episode)),
            };
            if !asked || removed.contains(&season) {
                continue;
            }
            let processing = title.monitored
                && (collection.monitored
                    || episodes
                        .iter()
                        .filter(in_season)
                        .any(|episode| episode.monitored));
            let available = episodes
                .iter()
                .filter(in_season)
                .any(|episode| with_files.contains(&episode.id));
            if !processing && !available {
                seasons.insert(season);
            }
        }
        Ok(seasons.into_iter().collect())
    }

    /// Seasons of `title` a finished maintenance action removed: its season
    /// subjects, the seasons of its episode subjects, every season for a
    /// title subject. A store error fails the caller (no list top-up).
    // ponytail: reads every succeeded candidate of the library; filter by
    // title in the store if libraries grow large.
    async fn maintenance_removed_seasons(
        &self,
        title: &Title,
        collections: &[Collection],
        episodes: &[Episode],
    ) -> AppResult<HashSet<i32>> {
        let candidates = self
            .services
            .customization
            .maintenance_evaluation
            .list_candidates(&MaintenanceCandidateQuery {
                rule_set_id: None,
                states: vec![MaintenanceCandidateState::Succeeded],
                library_id: Some(title.library_id.clone()),
                limit: None,
            })
            .await?;
        let mut removed = HashSet::new();
        for candidate in candidates.iter().filter(|candidate| {
            candidate.title_id == title.id && maintenance_kind_removes_media(&candidate.action_kind)
        }) {
            match candidate.subject_kind.as_str() {
                "season" => removed.extend(
                    collections
                        .iter()
                        .filter(|collection| collection.id == candidate.subject_id)
                        .filter_map(collection_season),
                ),
                "episode" => removed.extend(
                    episodes
                        .iter()
                        .filter(|episode| episode.id == candidate.subject_id)
                        .filter_map(|episode| {
                            episode_season(episode).or_else(|| {
                                collections
                                    .iter()
                                    .find(|collection| {
                                        episode.collection_id.as_deref()
                                            == Some(collection.id.as_str())
                                    })
                                    .and_then(collection_season)
                            })
                        }),
                ),
                _ => removed.extend(collections.iter().filter_map(collection_season)),
            }
        }
        Ok(removed)
    }

    /// The monitor type and selection a request for `title`, already in the
    /// library, is stored with: `advanced` with the seasons still missing.
    /// Refused when none are (Seerr's NoSeasonsAvailableError).
    pub(crate) async fn narrow_request_to_missing_seasons(
        &self,
        title: &Title,
        monitor_type: Option<&str>,
        selection: Option<&MonitorSelection>,
        origin: &MediaRequestOrigin,
    ) -> AppResult<(Option<String>, Option<MonitorSelection>)> {
        let wanted = (monitor_type == Some(MONITOR_TYPE_ADVANCED)).then(|| {
            selection
                .map(|selection| selection.seasons.as_slice())
                .unwrap_or(&[])
        });
        let seasons = self
            .requestable_series_seasons(title, wanted, *origin != MediaRequestOrigin::Manual)
            .await?;
        if seasons.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::TITLE_ALREADY_EXISTS_TARGET_LIBRARY,
                "every requested season is already in the library",
            ));
        }
        Ok((
            Some(MONITOR_TYPE_ADVANCED.to_string()),
            Some(MonitorSelection {
                seasons,
                series_movies: vec![],
            }),
        ))
    }

    /// Approve a series request whose title the library already holds:
    /// settle this request only (another requester's seasons stay theirs),
    /// then monitor the seasons it asks for that are still missing, as Seerr
    /// updates an existing Sonarr series (sonarr.ts:214-257). The caller
    /// searches the title. Returns the title id.
    pub(crate) async fn approve_series_top_up(
        &self,
        actor: &User,
        request: &MediaRequest,
        title: Title,
        selection: Option<&MonitorSelection>,
        mut resolution: MediaRequestResolution,
    ) -> AppResult<String> {
        let _title_guard = self
            .runtime
            .jobs
            .interactive_operation_guards
            .try_acquire(&format!("maintenance-title:{}", title.id))
            .await
            .ok_or_else(|| {
                AppError::validation_refused(
                    crate::error_reasons::media_requests::TITLE_BEING_MODIFIED,
                    "title is being modified; retry approval",
                )
            })?;
        let title = self
            .services
            .catalog
            .titles
            .get_by_id(&title.id)
            .await?
            .ok_or_else(|| {
                AppError::validation_refused(
                    crate::error_reasons::media_requests::TITLE_CHANGED_DURING_APPROVAL,
                    "title changed during approval; retry",
                )
            })?;
        let seasons = self
            .requestable_series_seasons(
                &title,
                selection.map(|selection| selection.seasons.as_slice()),
                request.origin != MediaRequestOrigin::Manual,
            )
            .await?;
        // The title a request names, so its requester counts as one of the
        // title's (Seerr keeps a season request on the media).
        resolution.created_title_id = Some(title.id.clone());
        let lease_days = resolution.approved_lease_days;
        let resolved = self
            .services
            .catalog
            .media_requests
            .resolve_pending(&request.id, resolution)
            .await?;
        if resolved.updated == 0 {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::NO_LONGER_PENDING,
                "request is no longer pending",
            ));
        }
        if let Some(event) = &resolved.event {
            self.publish_stored_domain_event(event).await;
        }
        if !seasons.is_empty()
            && crate::catalog::workflow::extract_monitor_type(&title.tags) == MONITOR_TYPE_ADVANCED
        {
            // An advanced title monitors only its selection; a later re-apply
            // of the monitor type would drop seasons missing from it.
            let titles = &self.services.catalog.titles;
            let mut stored = titles
                .get_title_monitor_selection(&title.id)
                .await?
                .unwrap_or_default();
            stored.seasons.extend(seasons.iter().copied());
            titles
                .replace_title_monitor_selection(&title.id, Some(stored.normalized()))
                .await?;
        }
        let collections = self
            .services
            .catalog
            .shows
            .list_collections_for_title(&title.id)
            .await?;
        for collection in collections.iter().filter(|collection| {
            collection_season(collection).is_some_and(|season| seasons.contains(&season))
        }) {
            self.apply_collection_monitoring_change(actor, &collection.id, true, true, true)
                .await?;
        }
        self.create_request_lifecycle_claims(actor, request, &title.id, lease_days)
            .await;
        Ok(title.id)
    }
}
