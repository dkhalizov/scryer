mod season_top_up;
pub mod snapshot;

use super::*;
use crate::domain_events::{
    new_global_domain_event, new_title_domain_event, title_context_snapshot,
};
use crate::ports::MediaRequestResolution;
use scryer_domain::{
    DomainEvent, DomainEventFilter, DomainEventPayload, DomainEventType, LibraryPermission,
    LifecycleClaim, LifecycleClaimKind, LifecycleClaimProducer, LifecycleClaimState,
    MONITOR_TYPE_ADVANCED, MediaRequestOrigin, MediaRequestResolvedEventData, MediaRequestStatus,
    MediaRequestSubmittedEventData, MonitorSelection, RequestDecisionOutcome,
    monitor_type_asks_for_past_seasons,
};
use snapshot::{MediaRequestMetadataSnapshot, MediaRequestMetadataSnapshotExt};
use std::collections::BTreeSet;

pub(crate) const TITLE_QUALITY_PROFILE_TAG_PREFIX: &str = "scryer:quality-profile:";
pub(crate) const TITLE_MONITOR_TYPE_TAG_PREFIX: &str = "scryer:monitor-type:";

impl AppUseCase {
    async fn prepare_request_approval_title(
        &self,
        actor: &User,
        request: NewTitle,
        library_id: String,
    ) -> AppResult<(Title, tokio::sync::OwnedMutexGuard<()>)> {
        let mut title = self
            .new_title_for_library(actor, request, library_id)
            .await?;
        let mut existing_id = None;
        for id in &title.external_ids {
            if let Some(existing) = self
                .services
                .catalog
                .titles
                .find_by_external_id_in_library_and_facet(
                    &title.library_id,
                    title.facet.clone(),
                    &id.source,
                    &id.value,
                )
                .await?
            {
                if existing_id.as_ref().is_some_and(|id| id != &existing.id) {
                    return Err(AppError::validation_refused(
                        crate::error_reasons::media_requests::EXTERNAL_IDS_MAP_MULTIPLE_TITLES,
                        "external ids map to multiple titles",
                    ));
                }
                existing_id = Some(existing.id);
            }
        }
        if let Some(id) = &existing_id {
            title.id = id.clone();
        }
        let guard = self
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
        if existing_id.is_some()
            && self
                .services
                .catalog
                .titles
                .get_by_id(&title.id)
                .await?
                .is_none()
        {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::TITLE_CHANGED_DURING_APPROVAL,
                "title changed during approval; retry",
            ));
        }
        Ok((title, guard))
    }
}

#[derive(Clone, Debug)]
pub struct SubmitMediaRequestInput {
    pub library_id: String,
    pub facet: MediaFacet,
    pub title: String,
    pub sort_title: Option<String>,
    pub slug: Option<String>,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub runtime_minutes: Option<i32>,
    pub language: Option<String>,
    pub content_status: Option<String>,
    pub rating_summary: TitleRatingSummary,
    pub requested_quality_profile_id: Option<String>,
    pub requested_monitor_type: Option<String>,
    /// Season/series-movie picks; only meaningful with the `advanced` monitor type.
    pub requested_monitor_selection: Option<MonitorSelection>,
    /// How long the requester wants the media kept, in days. `None` is forever
    /// (spec 0003 FR-040).
    pub requested_lease_days: Option<i64>,
    pub external_ids: Vec<ExternalId>,
    /// Where the request came from. Only the list engine sets anything other
    /// than `Manual`; GraphQL submissions are always manual.
    pub origin: MediaRequestOrigin,
    /// The item's rank on the list that submitted it, when the list ranks it.
    pub list_rank: Option<i64>,
    pub admission: MediaRequestAdmission,
}

/// How a submitted request is admitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaRequestAdmission {
    /// The requester's grants and the request rules decide.
    #[default]
    Evaluate,
    /// The request waits for a person even when grants or rules would approve
    /// it. A denial still stands. Title managers and admins hold Request
    /// themselves (fork P8), and the hold keeps their grants from approving it.
    HoldForReview,
}

#[derive(Clone, Debug)]
pub struct SubmitMediaRequestOutcome {
    pub request_id: String,
}

#[derive(Clone, Debug)]
pub struct ApproveMediaRequestOutcome {
    pub title_id: String,
    pub wanted_search: Option<WantedSearchOutcome>,
    pub search_error: Option<String>,
    /// Compatibility fallback error for repositories without a shared claim
    /// transaction. SQL stores commit retention claims with request approval;
    /// a failed claim write leaves the request pending and retryable.
    pub claim_error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ListMediaRequestsInput {
    pub facet: Option<MediaFacet>,
    pub library_ids: Option<Vec<String>>,
    pub status: Option<MediaRequestStatus>,
    /// Restrict the queue to requests this user is a requester on. Only the
    /// manager queue reads it; the caller's own list is always their own.
    pub requester_user_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct UpdateMediaRequestInput {
    pub request_id: String,
    pub requested_quality_profile_id: String,
    pub requested_monitor_type: Option<String>,
    pub requested_monitor_selection: Option<MonitorSelection>,
    /// Omission preserves the lease; `Some(None)` explicitly requests forever.
    pub requested_lease_days: Option<Option<i64>>,
}

/// Where a resolution's policy provenance comes from, carried from the
/// evaluation to the row, the event, and the claim in one piece so the four can
/// never disagree (spec 0003 FR-016).
#[derive(Clone, Debug, Default)]
pub(crate) struct RequestDecisionProvenance {
    pub(crate) decision_id: Option<String>,
    pub(crate) decided_by_rule_set_ids: Vec<String>,
    /// Tags the policy emitted, already narrowed to the labels the tag registry
    /// defines. Applied to the created title only on an approval; a denial
    /// keeps them in the trace and the event alone (FR-050). The unfiltered
    /// list the rules asked for stays in the decision trace.
    pub(crate) policy_tags: Vec<String>,
    pub(crate) reason_codes: Vec<String>,
}

impl RequestDecisionProvenance {
    fn from_evaluation(evaluation: &crate::request_rules::RequestEvaluation) -> Self {
        Self {
            decision_id: evaluation.decision_id.clone(),
            decided_by_rule_set_ids: evaluation.deciding_rule_set_ids.clone(),
            policy_tags: evaluation.tags.clone(),
            reason_codes: evaluation
                .reasons
                .iter()
                .map(|reason| reason.code.clone())
                .collect(),
        }
    }
}

/// A held request never approves itself: an approval becomes a wait for
/// review, and a denial stands.
fn apply_admission_floor(
    evaluation: &mut crate::request_rules::RequestEvaluation,
    admission: MediaRequestAdmission,
) {
    if admission == MediaRequestAdmission::HoldForReview
        && evaluation.effective_outcome == RequestDecisionOutcome::AutoApprove
    {
        evaluation.effective_outcome = RequestDecisionOutcome::ManualReview;
    }
}

/// A submission whose request row was committed, and what acting on the
/// verdict came to. The request exists even when that action failed.
pub(crate) struct CommittedMediaRequest {
    pub request_id: String,
    pub decision: AppResult<()>,
}

impl AppUseCase {
    pub async fn submit_media_request(
        &self,
        actor: &User,
        input: SubmitMediaRequestInput,
    ) -> AppResult<SubmitMediaRequestOutcome> {
        let committed = self.submit_media_request_committed(actor, input).await?;
        committed.decision?;
        Ok(SubmitMediaRequestOutcome {
            request_id: committed.request_id,
        })
    }

    /// Submit a request and report its id once the row is committed, even
    /// when approving or denying it afterwards fails. A caller that records
    /// the id can then find the request again instead of filing another.
    pub(crate) async fn submit_media_request_committed(
        &self,
        actor: &User,
        input: SubmitMediaRequestInput,
    ) -> AppResult<CommittedMediaRequest> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::REQUEST_TITLE_REQUIRED,
                "request title is required",
            ));
        }

        let mut external_ids = normalize_media_request_external_ids(input.external_ids)?;
        if external_ids.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::MEDIA_REQUESTS_INVALID,
                "media requests must include SMG external identifiers",
            ));
        }
        if !external_ids
            .iter()
            .any(is_smg_request_correlation_external_id)
        {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::MEDIA_REQUESTS_INVALID,
                "media requests must include a searchable SMG identifier",
            ));
        }

        let library = self
            .services
            .catalog
            .libraries
            .get_by_id(input.library_id.trim())
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::LIBRARY_NOT_FOUND,
                    "library not found",
                )
            })?;

        if library.facet != input.facet {
            return Err(AppError::validation_refused(crate::error_reasons::media_requests::LIBRARY_FACET_DOES_NOT_MATCH_REQUESTED_MEDIA_FACET, "library facet does not match requested media facet"));
        }

        self.require_request_submission_permission(actor, &library.id, input.admission)
            .await?;
        let list_movie = input.origin.subscription_id().is_some()
            && input.requested_monitor_type.as_deref() == Some("advanced")
            && input
                .requested_monitor_selection
                .as_ref()
                .is_some_and(|selection| {
                    selection.seasons.is_empty() && selection.series_movies.len() == 1
                });
        let metadata_enrichment = if list_movie {
            let movie = &input
                .requested_monitor_selection
                .as_ref()
                .expect("movie selection checked above")
                .series_movies[0];
            self.enrich_request_draft(&MediaFacet::Movie, movie.external_ids.clone())
                .await
        } else {
            self.enrich_request_draft(&input.facet, external_ids.clone())
                .await
        };
        let mut library_title = None;
        if !list_movie {
            // fork (P64 review): the row keeps only confirmed ids, but the
            // library check reads every id the requester named too: a title
            // holding any of them is refused, as before.
            let submitted_ids =
                std::mem::replace(&mut external_ids, metadata_enrichment.external_ids);
            if let Err(refused) = self
                .ensure_request_subject_is_not_in_library(
                    &library.id,
                    library.facet.clone(),
                    &normalize_media_request_external_ids(
                        [submitted_ids, external_ids.clone()].concat(),
                    )?,
                )
                .await
            {
                // fork (P69): a series the library holds may be requested for
                // the seasons it still lacks (Seerr MediaRequest.ts:400-440).
                // Found by confirmed ids only: a hit on an id the requester
                // alone named keeps the refusal (P64 review).
                if input.facet == MediaFacet::Series {
                    library_title = self
                        .request_library_title(&library.id, &input.facet, &external_ids)
                        .await?;
                }
                if library_title.is_none() {
                    return Err(refused);
                }
            }
        }
        let profile_reference_guard = self
            .runtime
            .catalog
            .quality_profile_reference_lock
            .lock()
            .await;
        let (requested_quality_profile_id, requested_quality_profile_name) = self
            .request_quality_profile_snapshot_for_submission(
                &library,
                input.requested_quality_profile_id,
            )
            .await?;
        let requested_monitor_type =
            normalize_requested_monitor_type(&input.facet, input.requested_monitor_type)?;
        let requested_monitor_selection = normalize_requested_monitor_selection(
            requested_monitor_type.as_deref(),
            input.requested_monitor_selection,
        )?;
        // fork (P69): narrowed to the seasons the library title still lacks.
        let (requested_monitor_type, requested_monitor_selection) = match &library_title {
            Some(title) => {
                self.narrow_request_to_missing_seasons(
                    title,
                    requested_monitor_type.as_deref(),
                    requested_monitor_selection.as_ref(),
                    &input.origin,
                )
                .await?
            }
            None => (requested_monitor_type, requested_monitor_selection),
        };
        // fork (P59): checked under the lock above, so concurrent submissions
        // see each other. List submissions keep filing their own row, which
        // resolution groups with the pending one.
        let requested_monitor_selection = if input.origin == MediaRequestOrigin::Manual {
            self.exclude_pending_requests(
                &library.id,
                &input.facet,
                &external_ids,
                requested_monitor_selection,
            )
            .await?
        } else {
            requested_monitor_selection
        };
        let requested_lease_days =
            crate::request_rules::validate_lease_days(input.requested_lease_days)?;
        let poster_url = metadata_enrichment.poster_url;
        let background_url = metadata_enrichment.background_url;
        // Kept, not consumed: the same snapshot that is persisted on the row is
        // what the rules are evaluated against, so the trace and the stored
        // facts can never describe different metadata.
        let metadata_snapshot = metadata_enrichment.snapshot;
        let metadata_snapshot_json = metadata_snapshot.to_json();
        let overview = metadata_enrichment
            .overview
            .or_else(|| normalized_optional_string(input.overview));
        let rating_summary = metadata_enrichment.rating_summary;
        let rating_summary =
            if rating_summary.rating.is_some() || !rating_summary.external_ratings.is_empty() {
                rating_summary
            } else {
                input.rating_summary
            };

        let request = NewMediaRequest {
            id: Id::new().0,
            library_id: library.id.clone(),
            facet: input.facet,
            identity_fingerprint: if list_movie {
                format!(
                    "list-movie:{}",
                    media_request_identity_fingerprint(
                        &requested_monitor_selection
                            .as_ref()
                            .expect("validated movie selection")
                            .series_movies[0]
                            .external_ids
                    )
                )
            } else {
                media_request_identity_fingerprint(&external_ids)
            },
            title,
            sort_title: normalized_optional_string(input.sort_title),
            slug: normalized_optional_string(input.slug),
            poster_url,
            background_url,
            year: input.year,
            overview,
            runtime_minutes: input.runtime_minutes,
            language: normalized_optional_string(input.language),
            content_status: normalized_optional_string(input.content_status),
            rating_summary,
            requested_quality_profile_id: Some(requested_quality_profile_id),
            requested_quality_profile_name: Some(requested_quality_profile_name),
            requested_monitor_type,
            requested_monitor_selection,
            requested_lease_days,
            metadata_snapshot_json,
            external_ids,
            created_by_user_id: actor.id.clone(),
            origin: input.origin,
        };
        let submitted_event = new_global_domain_event(
            actor,
            DomainEventPayload::MediaRequestSubmitted(MediaRequestSubmittedEventData {
                request_id: request.id.clone(),
                library_id: request.library_id.clone(),
                facet: request.facet.clone(),
                title_name: request.title.clone(),
                external_ids: request.external_ids.clone(),
                poster_url: request.poster_url.clone(),
                year: request.year,
                requested_quality_profile_id: request.requested_quality_profile_id.clone(),
                requested_quality_profile_name: request.requested_quality_profile_name.clone(),
                requested_monitor_type: request.requested_monitor_type.clone(),
                requested_lease_days: request.requested_lease_days,
            }),
        );

        let request_id = request.id.clone();
        // Evaluate the draft before adding its row to the repositories that
        // supply history facts. A submission must see the same prior-request
        // state that preflight saw for this draft.
        let mut evaluation = self
            .evaluate_request_draft(
                actor,
                &library,
                &request_draft_from_new_media_request(&request, input.list_rank),
                &metadata_snapshot,
                crate::request_rules::RequestEvaluationPurpose::Submit {
                    request_id: request_id.clone(),
                },
            )
            .await?;
        apply_admission_floor(&mut evaluation, input.admission);
        self.add_list_request_tags(
            &request.origin,
            &request.facet,
            &request.library_id,
            &mut evaluation.tags,
        )
        .await;

        let submission = self
            .services
            .catalog
            .media_requests
            .submit(request, actor, submitted_event)
            .await?;
        drop(profile_reference_guard);
        self.publish_stored_domain_event(&submission.event).await;
        let submitted_request = submission.request;
        self.stamp_request_decision(&request_id, &evaluation).await;
        let decision = self
            .act_on_request_decision(actor, submitted_request, &evaluation)
            .await;

        Ok(CommittedMediaRequest {
            request_id,
            decision,
        })
    }

    /// fork (P59): Seerr's duplicate rule (MediaRequest.ts:229, 396-438). A
    /// movie another request is waiting on is refused; a series request drops
    /// the seasons other pending requests hold and is refused when none are
    /// left. Only pending rows count: an approved request's title is already
    /// in the library (refused before this), or was deleted, which clears it
    /// (D101).
    async fn exclude_pending_requests(
        &self,
        library_id: &str,
        facet: &MediaFacet,
        external_ids: &[ExternalId],
        selection: Option<MonitorSelection>,
    ) -> AppResult<Option<MonitorSelection>> {
        let pending = self
            .pending_same_subject_requests(library_id, facet, external_ids)
            .await?;
        if pending.is_empty() {
            return Ok(selection);
        }
        let already_requested = || {
            AppError::validation_refused(
                crate::error_reasons::media_requests::ALREADY_REQUESTED,
                "this title is already requested",
            )
        };
        // A movie, or a pending request for the whole series, leaves nothing.
        if *facet == MediaFacet::Movie
            || pending
                .iter()
                .any(|request| request.requested_monitor_selection.is_none())
        {
            return Err(already_requested());
        }
        // fork (P59 review, P70, P69): a whole-series request next to partial ones
        // stays whole: only an advanced request carries a season list
        // (`normalize_requested_monitor_selection`). A person approving either one
        // with no override merges the pending siblings (`merge_pending_siblings`),
        // so the whole series is monitored and every row it covers is resolved
        // (`request_resolution_settles`); a row an approval does not cover stays pending
        // and its own approval tops up the title. No season is lost or fetched
        // twice. Seerr expands to the season list instead (MediaRequest.ts:384,
        // :434); same seasons end up wanted.
        let Some(mut selection) = selection else {
            return Ok(None);
        };
        let held: BTreeSet<i32> = pending
            .iter()
            .filter_map(|request| request.requested_monitor_selection.as_ref())
            .flat_map(|held| held.seasons.iter().copied())
            .collect();
        selection.seasons.retain(|season| !held.contains(season));
        if selection.is_empty() {
            return Err(already_requested());
        }
        Ok(Some(selection))
    }

    /// fork (P118): what an edited request may ask for (Seerr's edit route,
    /// request.ts:593-648): the seasons it already held stay, an added one
    /// only when no other pending request holds it and the library still lacks
    /// it. `None` when the edit asks for no season it may have. Called under
    /// `quality_profile_reference_lock`, so concurrent edits see each other.
    async fn exclude_held_seasons_from_edit(
        &self,
        request: &MediaRequest,
        mut selection: MonitorSelection,
    ) -> AppResult<Option<MonitorSelection>> {
        let asks_for_every_season = |request: &MediaRequest| {
            request.requested_monitor_selection.is_none()
                && monitor_type_asks_for_past_seasons(request.requested_monitor_type.as_deref())
        };
        if asks_for_every_season(request) {
            return Ok(Some(selection));
        }
        // No picks here means a type asking for no aired season
        // (`futureepisodes`, `none`, `unmonitored`): it holds none.
        let current = request
            .requested_monitor_selection
            .as_ref()
            .map_or(&[][..], |current| current.seasons.as_slice());
        let mut added = selection.seasons.clone();
        added.retain(|season| !current.contains(season));
        if added.is_empty() {
            return Ok(Some(selection));
        }
        for other in self
            .pending_same_subject_requests(
                &request.library_id,
                &request.facet,
                &request.external_ids,
            )
            .await?
            .iter()
            .filter(|other| other.id != request.id)
        {
            if asks_for_every_season(other) {
                added.clear();
            } else if let Some(held) = &other.requested_monitor_selection {
                added.retain(|season| !held.seasons.contains(season));
            }
        }
        if request.facet == MediaFacet::Series
            && !added.is_empty()
            && let Some(title) = self
                .request_library_title(&request.library_id, &request.facet, &request.external_ids)
                .await?
        {
            added = self
                .requestable_series_seasons(
                    &title,
                    Some(&added),
                    request.origin != MediaRequestOrigin::Manual,
                    true,
                )
                .await?;
        }
        selection
            .seasons
            .retain(|season| current.contains(season) || added.contains(season));
        Ok((!selection.is_empty()).then_some(selection))
    }

    /// fork (P59 review, P64): the pending rows of a facet that name the same
    /// subject, the rule resolution groups by (`resolve_pending_overlapping`):
    /// the highest-precedence id source both sets hold carries one equal value.
    /// Sharing any id is not enough: a row stored before the P64 review kept
    /// every id its requester named, so it could list other titles' ids.
    async fn pending_same_subject_requests(
        &self,
        library_id: &str,
        facet: &MediaFacet,
        external_ids: &[ExternalId],
    ) -> AppResult<Vec<MediaRequest>> {
        Ok(self
            .services
            .catalog
            .media_requests
            .list(MediaRequestQuery {
                facet: Some(facet.clone()),
                library_ids: Some(vec![library_id.to_string()]),
                status: Some(MediaRequestStatus::Pending),
                requester_user_id: None,
            })
            .await?
            .into_iter()
            .filter(|request| {
                !request.is_list_series_movie()
                    && scryer_domain::request_ids_name_same_subject(
                        facet,
                        &request.external_ids,
                        external_ids,
                    )
            })
            .collect())
    }

    /// fork (P70): approving a request resolves every pending request for the
    /// same title (`resolve_pending_overlapping`) but monitors only the
    /// approved row's picks. Seerr keeps each request's own seasons, so the
    /// merge restores that: an advanced request approved by a person, with no
    /// approver override (a selection equal to the row's own is none), also
    /// monitors what its pending siblings asked for. A sibling that monitors
    /// the whole series with back seasons wins, as its type and no selection;
    /// `futureepisodes` has no back seasons, so it never displaces the picks
    /// (our choice, Seerr has no equivalent). Policy auto-approval does not
    /// merge: a pending sibling there is a held request, and another user's
    /// policy decision must not release its content. A list movie owns one
    /// movie and never merges.
    /// ponytail: a whole-series request being approved does not absorb an
    /// advanced sibling (a whole type already covers a season pick except
    /// futureepisodes).
    ///
    /// fork (P71): also returns the siblings merged, as read. The merge is
    /// read before the approval transaction, so the store settles the
    /// approval only if each of them is still pending, covered and asking for
    /// what was read there (`approve_with_title`); a sibling cancelled,
    /// rejected or re-picked in between (narrowed too, P71 review) rolls the
    /// approval back for a retry, so the rows merged are exactly the rows
    /// settled. A sibling filed in between is settled only when the merged
    /// picks cover it, and otherwise stays pending.
    async fn merge_pending_siblings(
        &self,
        request: &MediaRequest,
        monitor_type: Option<String>,
        selection: Option<MonitorSelection>,
    ) -> AppResult<(Option<String>, Option<MonitorSelection>, Vec<MediaRequest>)> {
        let Some(mut merged) = selection else {
            return Ok((monitor_type, None, Vec::new()));
        };
        // fork (P70 review): a list movie keeps its own movie; the parent's
        // pending requests are not its picks (`resolve_pending_overlapping_tx`
        // resolves only its own fingerprint).
        if request.is_list_series_movie() || request.facet != MediaFacet::Series {
            return Ok((monitor_type, Some(merged), Vec::new()));
        }
        let mut consumed = Vec::new();
        let siblings = self
            .pending_same_subject_requests(
                &request.library_id,
                &request.facet,
                &request.external_ids,
            )
            .await?;
        for sibling in siblings
            .into_iter()
            .filter(|sibling| sibling.id != request.id)
        {
            match sibling.requested_monitor_selection.clone() {
                Some(held) => {
                    merged.seasons.extend(held.seasons);
                    merged.series_movies.extend(held.series_movies);
                    consumed.push(sibling);
                }
                None => {
                    let sibling_type = normalize_requested_monitor_type(
                        &request.facet,
                        sibling.requested_monitor_type.clone(),
                    )?;
                    // fork (P70 review): futureepisodes monitors no back season.
                    if sibling_type.as_deref().is_none_or(|sibling_type| {
                        monitor_type_to_monitored(sibling_type) && sibling_type != "futureepisodes"
                    }) {
                        // fork (P71): the whole series it asks for is what the
                        // approval monitors, so it must be settled with it.
                        return Ok((sibling_type, None, vec![sibling]));
                    }
                }
            }
        }
        Ok((monitor_type, Some(merged.normalized()), consumed))
    }

    /// The grant a submission needs: Request, which a title manager holds
    /// through Manage Titles (fork P8). A held request still waits for review
    /// whatever their grants allow, so Manage Titles cannot approve it.
    async fn require_request_submission_permission(
        &self,
        actor: &User,
        library_id: &str,
        admission: MediaRequestAdmission,
    ) -> AppResult<()> {
        if admission == MediaRequestAdmission::HoldForReview {
            return self.require_own_request_permission(actor, library_id).await;
        }
        self.require_library_permission(actor, library_id, LibraryPermission::Request)
            .await
    }

    /// The grant a requester needs to see, change and withdraw a request of
    /// their own: either one that let them file it. Since fork P8 a title
    /// manager holds Request, so the ManageTitles branch below is redundant;
    /// it is kept to keep the upstream diff small.
    async fn require_own_request_permission(
        &self,
        actor: &User,
        library_id: &str,
    ) -> AppResult<()> {
        if self
            .has_library_permission(actor, library_id, LibraryPermission::ManageTitles)
            .await?
        {
            return Ok(());
        }
        self.require_library_permission(actor, library_id, LibraryPermission::Request)
            .await
    }

    /// Write the verdict's provenance onto a request row that is still pending.
    ///
    /// Best effort: the request exists and the requester has been told so, and a
    /// store that refuses the stamp must not turn a successful submission into
    /// an error. The trace itself is already written.
    async fn stamp_request_decision(
        &self,
        request_id: &str,
        evaluation: &crate::request_rules::RequestEvaluation,
    ) {
        if let Err(error) = self
            .services
            .catalog
            .media_requests
            .record_decision_on_request(
                request_id,
                evaluation.decision_id.as_deref(),
                &evaluation.deciding_rule_set_ids,
                &evaluation.tags,
            )
            .await
        {
            tracing::warn!(
                request_id,
                error = %error,
                "could not stamp the request rule verdict onto the request"
            );
        }
    }

    /// Do what the verdict says. `ManualReview` deliberately does nothing: the
    /// request stays pending and waits for a person.
    async fn act_on_request_decision(
        &self,
        actor: &User,
        request: MediaRequest,
        evaluation: &crate::request_rules::RequestEvaluation,
    ) -> AppResult<()> {
        let provenance = RequestDecisionProvenance::from_evaluation(evaluation);
        match evaluation.effective_outcome {
            RequestDecisionOutcome::AutoApprove => {
                self.auto_approve_submitted_media_request(actor, request, provenance)
                    .await
            }
            RequestDecisionOutcome::Deny => {
                self.deny_submitted_media_request(&request, provenance)
                    .await
            }
            RequestDecisionOutcome::ManualReview => Ok(()),
        }
    }

    pub async fn list_media_requests(
        &self,
        actor: &User,
        input: ListMediaRequestsInput,
    ) -> AppResult<Vec<MediaRequest>> {
        let allowed_ids = self
            .authorized_library_ids(actor, input.facet.clone(), LibraryPermission::ManageTitles)
            .await?;
        let allowed_ids = allowed_ids.into_iter().collect::<HashSet<_>>();

        let library_ids = match input.library_ids {
            Some(requested_ids) => requested_ids
                .into_iter()
                .filter(|id| allowed_ids.contains(id))
                .collect::<Vec<_>>(),
            None => allowed_ids.into_iter().collect::<Vec<_>>(),
        };

        if library_ids.is_empty() {
            return Ok(Vec::new());
        }

        self.services
            .catalog
            .media_requests
            .list(MediaRequestQuery {
                facet: input.facet,
                library_ids: Some(library_ids),
                status: input.status,
                requester_user_id: input
                    .requester_user_id
                    .map(|user_id| user_id.trim().to_string())
                    .filter(|user_id| !user_id.is_empty()),
            })
            .await
    }

    pub async fn list_my_media_requests(
        &self,
        actor: &User,
        input: ListMediaRequestsInput,
    ) -> AppResult<Vec<MediaRequest>> {
        // Either grant that can file a request shows the requester their own.
        let mut allowed_ids = HashSet::new();
        for permission in [LibraryPermission::Request, LibraryPermission::ManageTitles] {
            allowed_ids.extend(
                self.authorized_library_ids(actor, input.facet.clone(), permission)
                    .await?,
            );
        }

        let library_ids = match input.library_ids {
            Some(requested_ids) => requested_ids
                .into_iter()
                .filter(|id| allowed_ids.contains(id))
                .collect::<Vec<_>>(),
            None => allowed_ids.into_iter().collect::<Vec<_>>(),
        };

        if library_ids.is_empty() {
            return Ok(Vec::new());
        }

        self.services
            .catalog
            .media_requests
            .list(MediaRequestQuery {
                facet: input.facet,
                library_ids: Some(library_ids),
                status: input.status,
                requester_user_id: Some(actor.id.clone()),
            })
            .await
    }

    /// Approve a pending request by hand.
    ///
    /// `lease_days` is the approver's override — `Some(Some(n))` for a finite
    /// window, `Some(None)` for forever, `None` to grant exactly what the
    /// requester asked for. `tags` likewise replaces the policy's tags outright
    /// rather than adding to them: an approver who edits the tag list means the
    /// list they typed (spec 0003 FR-050).
    // Eight parameters because each one is a separate thing the approver can
    // decide, and two of them are nested options whose meaning is exactly the
    // distinction between "not said" and "said nothing"; a struct would flatten
    // that back into a field nobody can read.
    #[allow(clippy::too_many_arguments)]
    pub async fn approve_media_request(
        &self,
        actor: &User,
        request_id: &str,
        quality_profile_id: &str,
        monitor_type: Option<String>,
        monitor_selection: Option<MonitorSelection>,
        lease_days: Option<Option<i64>>,
        tags: Option<Vec<String>>,
    ) -> AppResult<ApproveMediaRequestOutcome> {
        let request = self
            .load_manageable_pending_media_request(actor, request_id)
            .await?;
        let approved_lease_days = match lease_days {
            Some(override_days) => crate::request_rules::validate_lease_days(override_days)?,
            None => crate::request_rules::validate_lease_days(request.requested_lease_days)?,
        };
        let approved_tags = match tags {
            // An approver's own list is held to the same bar as the tag editor:
            // a label nobody defined is an error they can fix in Settings.
            Some(tags) => {
                let tags = crate::request_rules::validate_tag_list(tags)?;
                self.require_registered_title_tags(&tags).await?;
                tags
            }
            // The row's policy tags were narrowed to registry-defined labels
            // when the evaluation ran, so what the approver saw on the row is
            // exactly what lands.
            None => request.policy_tags.clone(),
        };
        let profile_reference_guard = self
            .runtime
            .catalog
            .quality_profile_reference_lock
            .lock()
            .await;
        self.require_library_permission(
            actor,
            &request.library_id,
            LibraryPermission::ManageTitles,
        )
        .await?;
        let (approved_quality_profile_id, approved_quality_profile_name) =
            self.quality_profile_snapshot(quality_profile_id).await?;
        let approved_monitor_type = match monitor_type {
            Some(value) => normalize_requested_monitor_type(&request.facet, Some(value))?,
            None => normalize_requested_monitor_type(
                &request.facet,
                request.requested_monitor_type.clone(),
            )?,
        };
        // An approver override replaces the requester's picks; without one the
        // request's stored selection is what gets applied.
        // fork (P70 review): the dialog always sends the picks it prefilled from
        // the row, so a selection equal to the row's own is not an override.
        let overridden = monitor_selection.as_ref().is_some_and(|selection| {
            request
                .requested_monitor_selection
                .as_ref()
                .map(MonitorSelection::normalized)
                != Some(selection.normalized())
        });
        let approved_monitor_selection = normalize_requested_monitor_selection(
            approved_monitor_type.as_deref(),
            monitor_selection.or_else(|| request.requested_monitor_selection.clone()),
        )?;
        // fork (P70): without an approver override, pending siblings' picks ride along.
        // A top-up settles only its own row, so it keeps its own picks (D116 checkpoint).
        let own_monitor = (
            approved_monitor_type.clone(),
            approved_monitor_selection.clone(),
        );
        let (approved_monitor_type, approved_monitor_selection, merged_siblings) = if overridden {
            (
                approved_monitor_type,
                approved_monitor_selection,
                Vec::new(),
            )
        } else {
            self.merge_pending_siblings(&request, approved_monitor_type, approved_monitor_selection)
                .await?
        };
        if request.is_list_series_movie()
            && (approved_monitor_type.as_deref() != Some("advanced")
                || approved_monitor_selection != request.requested_monitor_selection)
        {
            return Err(AppError::validation_refused(crate::error_reasons::media_requests::LIST_MOVIE_APPROVAL_MUST_RETAIN_SELECTED_MOVIE, "a list movie approval must retain its selected movie"));
        }
        // fork (P69): a series the library already holds gets the seasons
        // asked for monitored on that title, not a new or reshaped title.
        if request.facet == MediaFacet::Series
            && !request.is_list_series_movie()
            && let Some(title) = self
                .request_library_title(&request.library_id, &request.facet, &request.external_ids)
                .await?
        {
            let mut event_data = media_request_resolved_event_data(
                &request,
                Some(title.id.clone()),
                Some(approved_quality_profile_id.clone()),
                Some(approved_quality_profile_name.clone()),
            );
            let provenance = RequestDecisionProvenance {
                decision_id: request.decision_id.clone(),
                decided_by_rule_set_ids: request.decided_by_rule_set_ids.clone(),
                policy_tags: approved_tags.clone(),
                reason_codes: Vec::new(),
            };
            apply_decision_provenance(&mut event_data, &provenance, approved_lease_days);
            let title_id = self
                .approve_series_top_up(
                    actor,
                    &request,
                    title,
                    own_monitor.0.as_deref(),
                    own_monitor.1.as_ref(),
                    MediaRequestResolution {
                        status: MediaRequestStatus::Approved,
                        resolved_by_user_id: Some(actor.id.clone()),
                        resolved_at: chrono::Utc::now(),
                        created_title_id: None,
                        approved_quality_profile_id: Some(approved_quality_profile_id),
                        approved_quality_profile_name: Some(approved_quality_profile_name),
                        approved_lease_days,
                        decision_id: provenance.decision_id,
                        decided_by_rule_set_ids: provenance.decided_by_rule_set_ids,
                        policy_tags: provenance.policy_tags,
                        event: new_global_domain_event(
                            actor,
                            DomainEventPayload::MediaRequestApproved(event_data),
                        ),
                    },
                )
                .await?;
            drop(profile_reference_guard);
            let (wanted_search, search_error) = match self
                .trigger_title_wanted_search(
                    actor,
                    &title_id,
                    SubmissionConflictPolicy::from_replace_flag(false),
                )
                .await
            {
                Ok(outcome) => (Some(outcome), None),
                Err(error) => (None, Some(error.to_string())),
            };
            return Ok(ApproveMediaRequestOutcome {
                title_id,
                wanted_search,
                search_error,
                claim_error: None,
            });
        }
        let mut new_title = media_request_to_new_title(
            &request,
            Some(&approved_quality_profile_id),
            approved_monitor_type.as_deref(),
            &approved_tags,
        );
        self.apply_list_route_to_request_title(&request, &mut new_title)
            .await;
        let (title, _title_guard) = self
            .prepare_request_approval_title(actor, new_title, request.library_id.clone())
            .await?;
        let provenance = RequestDecisionProvenance {
            decision_id: request.decision_id.clone(),
            decided_by_rule_set_ids: request.decided_by_rule_set_ids.clone(),
            policy_tags: approved_tags.clone(),
            reason_codes: Vec::new(),
        };
        let mut event_data = media_request_resolved_event_data(
            &request,
            Some(title.id.clone()),
            Some(approved_quality_profile_id.clone()),
            Some(approved_quality_profile_name.clone()),
        );
        apply_decision_provenance(&mut event_data, &provenance, approved_lease_days);
        let resolved_event =
            new_global_domain_event(actor, DomainEventPayload::MediaRequestApproved(event_data));
        let added_event = new_title_domain_event(
            actor,
            &title,
            DomainEventPayload::TitleAdded(scryer_domain::TitleAddedEventData {
                title: title_context_snapshot(&title),
            }),
        );
        let (created, resolution, added_event) = self
            .services
            .catalog
            .media_requests
            .approve_with_title(
                // fork (P69 review): the rows settled are judged by what is approved.
                &request_as_approved(
                    &request,
                    approved_monitor_type.as_deref(),
                    approved_monitor_selection.as_ref(),
                ),
                // fork (P71): settled with the approval or it rolls back.
                &merged_siblings,
                title.clone(),
                TitleOptionsPatch {
                    monitor_selection: Some(approved_monitor_selection),
                    ..TitleOptionsPatch::default()
                },
                MediaRequestResolution {
                    status: MediaRequestStatus::Approved,
                    resolved_by_user_id: Some(actor.id.clone()),
                    resolved_at: chrono::Utc::now(),
                    created_title_id: Some(title.id.clone()),
                    approved_quality_profile_id: Some(approved_quality_profile_id),
                    approved_quality_profile_name: Some(approved_quality_profile_name),
                    approved_lease_days,
                    decision_id: provenance.decision_id.clone(),
                    decided_by_rule_set_ids: provenance.decided_by_rule_set_ids.clone(),
                    policy_tags: provenance.policy_tags.clone(),
                    event: resolved_event,
                },
                added_event,
            )
            .await?;
        drop(profile_reference_guard);
        // The approval created (or reused) a title row in one transaction; a
        // new row is a new matcher identity. `publish_stored_domain_event`
        // below would do this via `TitleAdded`, but only when the event was
        // actually stored.
        self.invalidate_monitored_title_matcher().await;
        if let Some(event) = &added_event {
            self.publish_stored_domain_event(event).await;
        }
        if let Some(event) = &resolution.event {
            self.publish_stored_domain_event(event).await;
        }
        let outcome = self.finish_add_title_with_outcome(created).await?;
        let title_id = outcome.title.id.clone();
        if request.is_list_series_movie() {
            self.services
                .catalog
                .titles
                .mark_title_metadata_hydration_due_now(&title_id)
                .await?;
            self.runtime.catalog.title_hydration_wake.notify_one();
            return Ok(ApproveMediaRequestOutcome {
                title_id,
                wanted_search: None,
                search_error: None,
                claim_error: None,
            });
        }
        let claim_error = self
            .create_request_lifecycle_claims(actor, &request, &title_id, approved_lease_days)
            .await;
        let wanted_search = match self
            .trigger_title_wanted_search(
                actor,
                &title_id,
                SubmissionConflictPolicy::from_replace_flag(false),
            )
            .await
        {
            Ok(wanted_search) => Some(wanted_search),
            Err(error) => {
                return Ok(ApproveMediaRequestOutcome {
                    title_id,
                    wanted_search: None,
                    search_error: Some(error.to_string()),
                    claim_error,
                });
            }
        };

        Ok(ApproveMediaRequestOutcome {
            title_id,
            wanted_search,
            search_error: None,
            claim_error,
        })
    }

    pub async fn dismiss_media_request(&self, actor: &User, request_id: &str) -> AppResult<u64> {
        let request = self
            .load_manageable_pending_media_request(actor, request_id)
            .await?;
        let resolved_event = new_global_domain_event(
            actor,
            DomainEventPayload::MediaRequestRejected(media_request_resolved_event_data(
                &request, None, None, None,
            )),
        );
        let resolution = self
            .services
            .catalog
            .media_requests
            .resolve_pending_overlapping(
                &request,
                MediaRequestResolution {
                    status: MediaRequestStatus::Rejected,
                    resolved_by_user_id: Some(actor.id.clone()),
                    resolved_at: chrono::Utc::now(),
                    created_title_id: None,
                    approved_quality_profile_id: None,
                    approved_quality_profile_name: None,
                    // A dismissal grants nothing, so there is no lease; the
                    // policy provenance already on the row rides along.
                    approved_lease_days: None,
                    decision_id: request.decision_id.clone(),
                    decided_by_rule_set_ids: request.decided_by_rule_set_ids.clone(),
                    policy_tags: request.policy_tags.clone(),
                    event: resolved_event,
                },
            )
            .await?;
        if let Some(event) = &resolution.event {
            self.publish_stored_domain_event(event).await;
        }
        // A dismissed request holds nothing. Releasing is best effort and
        // idempotent: a request that never reached approval has no claim, and
        // the repository answers zero.
        self.release_request_lifecycle_claims(&request.id, CLAIM_RELEASE_REQUEST_REJECTED)
            .await;
        if resolution.updated > 0 {
            // A list must not submit what a reviewer just turned down.
            self.remember_rejected_list_request(actor, &request).await;
        }
        Ok(resolution.updated)
    }

    /// Put a dismissed (rejected) request back into the queue as pending.
    ///
    /// Only someone who could have resolved it may reopen it. The request keeps
    /// its submitter, requesters, creation date, preferences and policy
    /// provenance; the reopen itself is recorded as its own lifecycle event
    /// naming who reopened it and when. Request rules are not run again: the
    /// row is not a new submission, so it neither counts as one nor gets
    /// approved or denied automatically. It simply waits for a person, and the
    /// usual edit and approve paths apply from there.
    pub async fn reopen_media_request(
        &self,
        actor: &User,
        request_id: &str,
    ) -> AppResult<MediaRequest> {
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::ID_REQUIRED,
                "media request id is required",
            ));
        }
        let request = self
            .services
            .catalog
            .media_requests
            .get(request_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::RESOURCE_NOT_FOUND,
                    "media request not found",
                )
            })?;
        self.require_library_permission(
            actor,
            &request.library_id,
            LibraryPermission::ManageTitles,
        )
        .await?;
        if request.status != MediaRequestStatus::Rejected {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::ONLY_DISMISSED_MEDIA_REQUEST_REOPENED,
                "only a dismissed media request can be reopened",
            ));
        }
        // A pending request for something the library already holds is
        // refused at submission; a reopened one is held to the same bar.
        let mut narrowed = None;
        if let Err(refused) = self
            .ensure_request_subject_is_not_in_library(
                &request.library_id,
                request.facet.clone(),
                &request.external_ids,
            )
            .await
        {
            // fork (P69): as at submission, a series request reopens while a
            // season it asks for is still missing.
            let title = if request.facet == MediaFacet::Series {
                self.request_library_title(
                    &request.library_id,
                    &request.facet,
                    &request.external_ids,
                )
                .await?
            } else {
                None
            };
            let Some(title) = title else {
                return Err(refused);
            };
            // fork (P69 review): stored narrowed, as submission stores it.
            narrowed = Some(
                self.narrow_request_to_missing_seasons(
                    &title,
                    request.requested_monitor_type.as_deref(),
                    request.requested_monitor_selection.as_ref(),
                    &request.origin,
                )
                .await?,
            );
        }

        let reopened_event = new_global_domain_event(
            actor,
            DomainEventPayload::MediaRequestReopened(media_request_submitted_event_data(
                &request,
                request.requested_quality_profile_id.clone(),
                request.requested_quality_profile_name.clone(),
                narrowed.as_ref().map_or_else(
                    || request.requested_monitor_type.clone(),
                    |(monitor_type, _)| monitor_type.clone(),
                ),
            )),
        );
        let reopened = self
            .services
            .catalog
            .media_requests
            .reopen_rejected(&request.id, narrowed, reopened_event)
            .await?;
        self.publish_stored_domain_event(&reopened.event).await;
        Ok(reopened.request)
    }

    pub async fn update_my_media_request(
        &self,
        actor: &User,
        input: UpdateMediaRequestInput,
    ) -> AppResult<MediaRequest> {
        // fork (P59): a request manager edits anyone's pending request, as
        // Seerr's MANAGE_REQUESTS does; the requester's own path is unchanged.
        let (request, manager_edit) = self
            .load_editable_pending_media_request(actor, &input.request_id)
            .await?;
        let library = self
            .services
            .catalog
            .libraries
            .get_by_id(&request.library_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::LIBRARY_NOT_FOUND,
                    "library not found",
                )
            })?;
        let profile_reference_guard = self
            .runtime
            .catalog
            .quality_profile_reference_lock
            .lock()
            .await;
        let (requested_quality_profile_id, requested_quality_profile_name) = self
            .request_quality_profile_snapshot_for_submission(
                &library,
                Some(input.requested_quality_profile_id),
            )
            .await?;
        let requested_monitor_type =
            normalize_requested_monitor_type(&request.facet, input.requested_monitor_type)?;
        let requested_monitor_selection = normalize_requested_monitor_selection(
            requested_monitor_type.as_deref(),
            input.requested_monitor_selection,
        )?;
        if request.is_list_series_movie()
            && (requested_monitor_type.as_deref() != Some("advanced")
                || requested_monitor_selection != request.requested_monitor_selection)
        {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::LIST_MOVIE_REQUEST_MUST_RETAIN_SELECTED_MOVIE,
                "a list movie request must retain its selected movie",
            ));
        }
        // fork (P118): an edit asking for nothing it may have changes nothing
        // and is accepted (Seerr answers 202).
        let requested_monitor_selection = match requested_monitor_selection {
            Some(selection) => match self
                .exclude_held_seasons_from_edit(&request, selection)
                .await?
            {
                Some(selection) => Some(selection),
                None => return Ok(request),
            },
            None => None,
        };
        let requested_lease_days = crate::request_rules::validate_lease_days(
            input
                .requested_lease_days
                .unwrap_or(request.requested_lease_days),
        )?;
        let mut submitted_event_data = media_request_submitted_event_data(
            &request,
            Some(requested_quality_profile_id.clone()),
            Some(requested_quality_profile_name.clone()),
            requested_monitor_type.clone(),
        );
        submitted_event_data.requested_lease_days = requested_lease_days;
        let updated_event = new_global_domain_event(
            actor,
            DomainEventPayload::MediaRequestUpdated(submitted_event_data),
        );

        let update = self
            .services
            .catalog
            .media_requests
            .update_pending_request_preferences(
                &request.id,
                requested_quality_profile_id,
                requested_quality_profile_name,
                requested_monitor_type,
                requested_monitor_selection,
                requested_lease_days,
                updated_event,
            )
            .await?;
        drop(profile_reference_guard);
        self.publish_stored_domain_event(&update.event).await;

        // Re-judged against the edit (spec 0003 FR-011): a pending request that
        // now matches an approve rule is approved, one that now matches a deny
        // rule is denied, and one that matches neither keeps waiting. The
        // *stored* snapshot is reused rather than re-enriched — an edit changes
        // the profile, the monitor, and the lease, never the subject — so the
        // edit cannot silently be judged against different metadata than the
        // submission was.
        let updated_request = update.request.clone();
        // fork (P59): a manager's edit is not a resubmission. Judging it would
        // run the rules on the manager's grants and approve it; it stays
        // pending for the manager to approve or dismiss (Seerr's edit route).
        if manager_edit {
            return Ok(updated_request);
        }
        let snapshot = updated_request.metadata_snapshot();
        let mut evaluation = self
            .evaluate_request_draft(
                actor,
                &library,
                &request_draft_from_media_request(&updated_request),
                &snapshot,
                crate::request_rules::RequestEvaluationPurpose::Resubmit {
                    request_id: updated_request.id.clone(),
                },
            )
            .await?;
        // The stamp below replaces the row's tags, so the list's own labels
        // are added again or an edit would drop them.
        self.add_list_request_tags(
            &updated_request.origin,
            &updated_request.facet,
            &updated_request.library_id,
            &mut evaluation.tags,
        )
        .await;
        self.stamp_request_decision(&updated_request.id, &evaluation)
            .await;
        self.act_on_request_decision(actor, updated_request, &evaluation)
            .await?;

        self.services
            .catalog
            .media_requests
            .get(&update.request.id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::RESOURCE_NOT_FOUND,
                    "media request not found",
                )
            })
    }

    pub async fn cancel_my_media_request(&self, actor: &User, request_id: &str) -> AppResult<u64> {
        let request = self
            .load_requester_pending_media_request(actor, request_id)
            .await?;
        let canceled_at = chrono::Utc::now();
        let canceled_event = new_global_domain_event(
            actor,
            DomainEventPayload::MediaRequestCanceled(media_request_resolved_event_data(
                &request, None, None, None,
            )),
        );

        let resolution = self
            .services
            .catalog
            .media_requests
            .resolve_pending(
                &request.id,
                MediaRequestResolution {
                    status: MediaRequestStatus::Canceled,
                    resolved_by_user_id: Some(actor.id.clone()),
                    resolved_at: canceled_at,
                    created_title_id: None,
                    approved_quality_profile_id: None,
                    approved_quality_profile_name: None,
                    // A cancellation grants nothing, so there is no lease; the
                    // policy provenance already on the row rides along.
                    approved_lease_days: None,
                    decision_id: request.decision_id.clone(),
                    decided_by_rule_set_ids: request.decided_by_rule_set_ids.clone(),
                    policy_tags: request.policy_tags.clone(),
                    event: canceled_event,
                },
            )
            .await?;
        if let Some(event) = &resolution.event {
            self.publish_stored_domain_event(event).await;
        }
        self.release_request_lifecycle_claims(&request.id, CLAIM_RELEASE_REQUEST_CANCELED)
            .await;
        Ok(resolution.updated)
    }

    async fn auto_approve_submitted_media_request(
        &self,
        actor: &User,
        request: MediaRequest,
        provenance: RequestDecisionProvenance,
    ) -> AppResult<()> {
        if request.status != MediaRequestStatus::Pending {
            return Ok(());
        }
        // `provenance.policy_tags` was already narrowed to registry-defined
        // labels when the evaluation produced it, so a rule naming a tag nobody
        // defined cannot fail the approval it just granted, and the row, the
        // event and the title all carry the same list.

        let approved_quality_profile_id =
            request
                .requested_quality_profile_id
                .clone()
                .ok_or_else(|| {
                    AppError::validation_refused(
                        crate::error_reasons::media_requests::APPROVED_QUALITY_PROFILE_REQUIRED,
                        "approved quality profile is required",
                    )
                })?;
        let approved_quality_profile_name = request
            .requested_quality_profile_name
            .clone()
            .ok_or_else(|| {
                AppError::validation_refused(
                    crate::error_reasons::media_requests::APPROVED_QUALITY_PROFILE_NAME_REQUIRED,
                    "approved quality profile name is required",
                )
            })?;
        let approved_monitor_type = normalize_requested_monitor_type(
            &request.facet,
            request.requested_monitor_type.clone(),
        )?;
        let approved_monitor_selection = normalize_requested_monitor_selection(
            approved_monitor_type.as_deref(),
            request.requested_monitor_selection.clone(),
        )?;
        // fork (P70 review): no `merge_pending_siblings` here. A pending sibling of
        // a policy approval is a held request; its picks are not this policy's to
        // release.
        // The requester's own lease is what a policy approval grants: nobody
        // overrode it, so `approved` and `requested` are the same window.
        let approved_lease_days = request.requested_lease_days;
        let profile_reference_guard = self
            .runtime
            .catalog
            .quality_profile_reference_lock
            .lock()
            .await;
        // fork (P69): as `approve_media_request`, a series the library holds
        // gets the asked seasons monitored on that title.
        if request.facet == MediaFacet::Series
            && !request.is_list_series_movie()
            && let Some(title) = self
                .request_library_title(&request.library_id, &request.facet, &request.external_ids)
                .await?
        {
            let mut event_data = media_request_resolved_event_data(
                &request,
                Some(title.id.clone()),
                Some(approved_quality_profile_id.clone()),
                Some(approved_quality_profile_name.clone()),
            );
            apply_decision_provenance(&mut event_data, &provenance, approved_lease_days);
            let title_id = self
                .approve_series_top_up(
                    actor,
                    &request,
                    title,
                    approved_monitor_type.as_deref(),
                    approved_monitor_selection.as_ref(),
                    MediaRequestResolution {
                        status: MediaRequestStatus::Approved,
                        resolved_by_user_id: Some(actor.id.clone()),
                        resolved_at: chrono::Utc::now(),
                        created_title_id: None,
                        approved_quality_profile_id: Some(approved_quality_profile_id),
                        approved_quality_profile_name: Some(approved_quality_profile_name),
                        approved_lease_days,
                        decision_id: provenance.decision_id.clone(),
                        decided_by_rule_set_ids: provenance.decided_by_rule_set_ids.clone(),
                        policy_tags: provenance.policy_tags.clone(),
                        event: new_global_domain_event(
                            actor,
                            DomainEventPayload::MediaRequestApproved(event_data),
                        ),
                    },
                )
                .await?;
            drop(profile_reference_guard);
            if let Err(error) = self
                .trigger_title_wanted_search_unchecked(
                    &title_id,
                    SubmissionConflictPolicy::from_replace_flag(false),
                )
                .await
            {
                tracing::warn!(
                    request_id = request.id.as_str(),
                    title_id = title_id.as_str(),
                    error = %error,
                    "auto-approved season request but wanted search failed"
                );
            }
            return Ok(());
        }
        let mut new_title = media_request_to_new_title(
            &request,
            Some(&approved_quality_profile_id),
            approved_monitor_type.as_deref(),
            &provenance.policy_tags,
        );
        self.apply_list_route_to_request_title(&request, &mut new_title)
            .await;
        let (title, _title_guard) = self
            .prepare_request_approval_title(actor, new_title, request.library_id.clone())
            .await?;
        let mut event_data = media_request_resolved_event_data(
            &request,
            Some(title.id.clone()),
            Some(approved_quality_profile_id.clone()),
            Some(approved_quality_profile_name.clone()),
        );
        apply_decision_provenance(&mut event_data, &provenance, approved_lease_days);
        let resolved_event =
            new_global_domain_event(actor, DomainEventPayload::MediaRequestApproved(event_data));
        let added_event = new_title_domain_event(
            actor,
            &title,
            DomainEventPayload::TitleAdded(scryer_domain::TitleAddedEventData {
                title: title_context_snapshot(&title),
            }),
        );
        let (created, resolution, added_event) = self
            .services
            .catalog
            .media_requests
            .approve_with_title(
                // fork (P69 review): the rows settled are judged by what is approved.
                &request_as_approved(
                    &request,
                    approved_monitor_type.as_deref(),
                    approved_monitor_selection.as_ref(),
                ),
                // fork (P70 review): policy auto-approval merges no sibling.
                &[],
                title.clone(),
                TitleOptionsPatch {
                    monitor_selection: Some(approved_monitor_selection),
                    ..TitleOptionsPatch::default()
                },
                MediaRequestResolution {
                    status: MediaRequestStatus::Approved,
                    resolved_by_user_id: Some(actor.id.clone()),
                    resolved_at: chrono::Utc::now(),
                    created_title_id: Some(title.id.clone()),
                    approved_quality_profile_id: Some(approved_quality_profile_id),
                    approved_quality_profile_name: Some(approved_quality_profile_name),
                    approved_lease_days,
                    decision_id: provenance.decision_id.clone(),
                    decided_by_rule_set_ids: provenance.decided_by_rule_set_ids.clone(),
                    policy_tags: provenance.policy_tags.clone(),
                    event: resolved_event,
                },
                added_event,
            )
            .await?;
        drop(profile_reference_guard);
        // The approval created (or reused) a title row in one transaction; a
        // new row is a new matcher identity. `publish_stored_domain_event`
        // below would do this via `TitleAdded`, but only when the event was
        // actually stored.
        self.invalidate_monitored_title_matcher().await;
        if let Some(event) = &added_event {
            self.publish_stored_domain_event(event).await;
        }
        let outcome = self.finish_add_title_with_outcome(created).await?;
        if let Some(event) = &resolution.event {
            self.publish_stored_domain_event(event).await;
        }
        // SQL approval already committed every resolved request's hold. This
        // fills the compatibility fallback for non-transactional repositories.
        self.create_request_lifecycle_claims(
            actor,
            &request,
            &outcome.title.id,
            approved_lease_days,
        )
        .await;

        if request.is_list_series_movie() {
            self.services
                .catalog
                .titles
                .mark_title_metadata_hydration_due_now(&outcome.title.id)
                .await?;
            self.runtime.catalog.title_hydration_wake.notify_one();
            return Ok(());
        }
        // Request policy already authorized this add; the requester usually
        // lacks ManageTitles, so the post-add search runs with system authority.
        if let Err(error) = self
            .trigger_title_wanted_search_unchecked(
                &outcome.title.id,
                SubmissionConflictPolicy::from_replace_flag(false),
            )
            .await
        {
            tracing::warn!(
                request_id = request.id.as_str(),
                title_id = outcome.title.id.as_str(),
                error = %error,
                "auto-approved media request but wanted search failed"
            );
        }

        Ok(())
    }

    /// Refuse a request because a rule said to (spec 0003 §4.4).
    ///
    /// `resolved_by_user_id` is `None`: nobody decided this, and stamping the
    /// requester — the only `User` in scope — would render in the UI as "you
    /// rejected your own request". No title is created, and the policy's tags
    /// stay in the trace and the event without ever reaching a title (FR-050).
    async fn deny_submitted_media_request(
        &self,
        request: &MediaRequest,
        provenance: RequestDecisionProvenance,
    ) -> AppResult<()> {
        let mut event_data = media_request_resolved_event_data(request, None, None, None);
        apply_decision_provenance(&mut event_data, &provenance, None);
        // System-authored: the event carries the deciding rules and their
        // reason codes instead of a person.
        let resolved_event = new_global_domain_event(
            crate::domain_events::DomainEventActor::system(),
            DomainEventPayload::MediaRequestRejected(event_data),
        );
        let resolution = self
            .services
            .catalog
            .media_requests
            .resolve_pending_overlapping(
                request,
                MediaRequestResolution {
                    status: MediaRequestStatus::Rejected,
                    resolved_by_user_id: None,
                    resolved_at: chrono::Utc::now(),
                    created_title_id: None,
                    approved_quality_profile_id: None,
                    approved_quality_profile_name: None,
                    approved_lease_days: None,
                    decision_id: provenance.decision_id.clone(),
                    decided_by_rule_set_ids: provenance.decided_by_rule_set_ids.clone(),
                    policy_tags: provenance.policy_tags.clone(),
                    event: resolved_event,
                },
            )
            .await?;
        if let Some(event) = &resolution.event {
            self.publish_stored_domain_event(event).await;
        }
        Ok(())
    }

    /// Write one retention claim per request the approval resolved.
    ///
    /// Every overlapping pending request the resolution swept up is a person
    /// who asked for this title, and each of them asked for their own window —
    /// so each gets its own claim keyed to its own request id. The approver's
    /// override applies to the request they actually approved; the others keep
    /// what they asked for.
    ///
    /// A finite lease is created **dormant**: the window measures how long the
    /// requester keeps the media, and it starts at the title's first import,
    /// not at the approval (WP6a's activation). A forever request is a keep,
    /// created active, because there is no clock to start.
    ///
    /// Returns a message when something failed. The approval is never rolled
    /// back (spec 0003 §4.5).
    async fn create_request_lifecycle_claims(
        &self,
        actor: &User,
        request: &MediaRequest,
        title_id: &str,
        approved_lease_days: Option<i64>,
    ) -> Option<String> {
        if request.is_list_series_movie() {
            return None;
        }
        let mut errors: Vec<String> = Vec::new();
        let resolved = self
            .resolved_requests_for_title(request, title_id)
            .await
            .unwrap_or_else(|error| {
                errors.push(format!("could not read the resolved requests: {error}"));
                Vec::new()
            });
        // Even if the read-back failed, the request that was approved is known.
        let mut targets: Vec<(String, Option<i64>)> =
            vec![(request.id.clone(), approved_lease_days)];
        for other in resolved {
            if other.id == request.id || targets.iter().any(|(id, _)| id == &other.id) {
                continue;
            }
            targets.push((other.id.clone(), other.approved_lease_days));
        }

        // SQL repositories commit these with the approval. The fallback keeps
        // repositories without a shared transaction compatible and does not
        // recreate a hold that was subsequently released or converted.
        let existing = match self
            .services
            .catalog
            .lifecycle_claims
            .list_for_title(title_id)
            .await
        {
            Ok(claims) => claims,
            Err(error) => return Some(format!("could not read request retention claims: {error}")),
        };
        let now = chrono::Utc::now();
        for (request_id, lease_days) in targets {
            if existing.iter().any(|claim| {
                claim.producer_ref.as_deref() == Some(&request_id)
                    && claim.producer == LifecycleClaimProducer::RequestLease
            }) {
                continue;
            }
            let Some(claim) = new_request_lifecycle_claim(
                &request_id,
                title_id,
                &request.library_id,
                lease_days,
                &actor.id,
                now,
            ) else {
                continue;
            };
            if let Err(error) = self.services.catalog.lifecycle_claims.create(&claim).await {
                tracing::error!(
                    request_id = request_id.as_str(),
                    title_id,
                    error = %error,
                    "approved a media request but could not write its retention claim"
                );
                errors.push(format!("request {request_id}: {error}"));
            }
        }

        (!errors.is_empty()).then(|| errors.join("; "))
    }

    /// The requests this approval resolved onto `title_id`, read back through
    /// the identity fingerprint. `resolve_pending_overlapping` reports only a
    /// row count, and each resolved row stamps `created_title_id`, so the
    /// fingerprint history filtered on that id is exactly the set.
    async fn resolved_requests_for_title(
        &self,
        request: &MediaRequest,
        title_id: &str,
    ) -> AppResult<Vec<MediaRequest>> {
        Ok(self
            .services
            .catalog
            .media_requests
            .history_for_fingerprint(&request.identity_fingerprint)
            .await?
            .into_iter()
            .filter(|candidate| {
                candidate.created_title_id.as_deref() == Some(title_id)
                    && candidate.status == MediaRequestStatus::Approved
            })
            .collect())
    }

    /// Withdraw whatever a request was holding. Best effort and idempotent: a
    /// request that never reached approval has no claim.
    async fn release_request_lifecycle_claims(&self, request_id: &str, reason: &str) {
        if let Err(error) = self
            .services
            .catalog
            .lifecycle_claims
            .release_for_producer_ref(
                LifecycleClaimProducer::RequestLease,
                request_id,
                reason,
                chrono::Utc::now(),
            )
            .await
        {
            tracing::warn!(
                request_id,
                reason,
                error = %error,
                "could not release a request's lifecycle claim"
            );
        }
    }

    // ── Administrator claim operations (spec 0003 FR-044) ───────────────────
    //
    // All four are gated on `ManageTitles` in the claim's *own* library rather
    // than on a global authority: a claim is a hold on one title, and the people
    // who may delete that title are exactly the people who may decide it stays.

    /// Every claim on a title, live and historical.
    pub async fn list_title_claims(
        &self,
        actor: &User,
        title_id: &str,
    ) -> AppResult<Vec<LifecycleClaim>> {
        let title = self
            .services
            .catalog
            .titles
            .get_by_id_without_external_ids(title_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::TITLE_NOT_FOUND,
                    "title not found",
                )
            })?;
        self.require_library_permission(actor, &title.library_id, LibraryPermission::ManageTitles)
            .await?;
        self.services
            .catalog
            .lifecycle_claims
            .list_for_title(title_id)
            .await
    }

    /// Push a live claim's window out to `expires_at`.
    ///
    /// The repository refuses this for a claim that is not live — an expired
    /// lease is not extended, it is replaced — so a stale UI cannot resurrect a
    /// window that already closed.
    pub async fn extend_title_claim(
        &self,
        actor: &User,
        claim_id: &str,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) -> AppResult<LifecycleClaim> {
        let claim = self.require_manageable_claim(actor, claim_id).await?;
        let now = chrono::Utc::now();
        if expires_at <= now
            || claim.kind != LifecycleClaimKind::RetainUntil
            || claim
                .expires_at
                .is_some_and(|current| expires_at <= current)
        {
            return Err(AppError::validation_refused(crate::error_reasons::media_requests::CLAIM_EXTENSION_MUST_LENGTHEN_FINITE_LEASE_INTO_FUTURE, "claim extension must lengthen a finite lease into the future"));
        }
        self.services
            .catalog
            .lifecycle_claims
            .extend(&claim.id, expires_at, now)
            .await?;
        self.reload_claim(&claim.id).await
    }

    /// Keep a title permanently: end its lease, so the title carries no
    /// expiry.
    ///
    /// Nothing replaces the lease. The original stays as history in the
    /// `converted` state, so the trail still says a request produced it and an
    /// administrator chose to drop the expiry.
    pub async fn convert_title_claim_to_permanent(
        &self,
        actor: &User,
        claim_id: &str,
    ) -> AppResult<LifecycleClaim> {
        let claim = self.require_manageable_claim(actor, claim_id).await?;
        self.services
            .catalog
            .lifecycle_claims
            .convert_to_permanent(&claim.id, chrono::Utc::now())
            .await?;
        self.reload_claim(&claim.id).await
    }

    /// Withdraw a claim by hand.
    pub async fn release_title_claim(
        &self,
        actor: &User,
        claim_id: &str,
        reason: &str,
    ) -> AppResult<LifecycleClaim> {
        let claim = self.require_manageable_claim(actor, claim_id).await?;
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::RELEASE_REASON_REQUIRED,
                "a release reason is required".to_string(),
            ));
        }
        self.services
            .catalog
            .lifecycle_claims
            .release_claim(&claim.id, reason, chrono::Utc::now())
            .await?;
        self.reload_claim(&claim.id).await
    }

    async fn require_manageable_claim(
        &self,
        actor: &User,
        claim_id: &str,
    ) -> AppResult<LifecycleClaim> {
        let claim = self
            .services
            .catalog
            .lifecycle_claims
            .get(claim_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::LIFECYCLE_CLAIM_NOT_FOUND,
                    "lifecycle claim not found",
                )
            })?;
        self.require_library_permission(actor, &claim.library_id, LibraryPermission::ManageTitles)
            .await?;
        Ok(claim)
    }

    async fn reload_claim(&self, claim_id: &str) -> AppResult<LifecycleClaim> {
        self.services
            .catalog
            .lifecycle_claims
            .get(claim_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::LIFECYCLE_CLAIM_NOT_FOUND,
                    "lifecycle claim not found",
                )
            })
    }

    pub async fn pending_media_request_counts(
        &self,
        actor: &User,
    ) -> AppResult<MediaRequestCounts> {
        let library_ids = self
            .authorized_library_ids(actor, None, LibraryPermission::ManageTitles)
            .await?;

        if library_ids.is_empty() {
            return Ok(MediaRequestCounts::default());
        }

        self.services
            .catalog
            .media_requests
            .count_pending_by_facet(&library_ids)
            .await
    }

    /// The same counts, per library and before any actor is considered, so a
    /// caller that answers for many actors — the navigation badges — counts
    /// once and filters in memory.
    pub(crate) async fn pending_media_request_counts_by_library(
        &self,
        library_ids: &[String],
    ) -> AppResult<HashMap<String, MediaRequestCounts>> {
        self.services
            .catalog
            .media_requests
            .count_pending_by_library_and_facet(library_ids)
            .await
    }

    pub async fn can_manage_media_requests(&self, actor: &User) -> AppResult<bool> {
        Ok(!self
            .authorized_library_ids(actor, None, LibraryPermission::ManageTitles)
            .await?
            .is_empty())
    }

    pub async fn can_access_media_requests(&self, actor: &User) -> AppResult<bool> {
        if self.can_manage_media_requests(actor).await? {
            return Ok(true);
        }

        Ok(!self
            .authorized_library_ids(actor, None, LibraryPermission::Request)
            .await?
            .is_empty())
    }

    pub async fn list_media_request_lifecycle_events_for_manager(
        &self,
        actor: &User,
        after_sequence: i64,
        limit: usize,
    ) -> AppResult<Vec<DomainEvent>> {
        let allowed_library_ids = self
            .authorized_library_ids(actor, None, LibraryPermission::ManageTitles)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        if allowed_library_ids.is_empty() {
            return Ok(Vec::new());
        }

        let target_len = if limit == 0 { 100 } else { limit.min(500) };
        let mut page_filter = DomainEventFilter {
            event_types: Some(media_request_lifecycle_event_types()),
            after_sequence: Some(after_sequence),
            limit: 500,
            ..DomainEventFilter::default()
        };
        let mut visible = Vec::new();

        loop {
            let events = self
                .services
                .events
                .domain_events
                .list(&page_filter)
                .await?;
            if events.is_empty() {
                break;
            }

            let next_sequence = events.last().map(|event| event.sequence);
            let batch_len = events.len();
            for event in events {
                if media_request_lifecycle_event_library_id(&event)
                    .is_some_and(|library_id| allowed_library_ids.contains(library_id))
                {
                    visible.push(event);
                    if visible.len() >= target_len {
                        return Ok(visible);
                    }
                }
            }

            if batch_len < 500 {
                break;
            }

            page_filter.after_sequence = next_sequence;
        }

        Ok(visible)
    }

    pub async fn list_media_request_lifecycle_events_for_actor(
        &self,
        actor: &User,
        after_sequence: i64,
        limit: usize,
    ) -> AppResult<Vec<DomainEvent>> {
        let manageable_library_ids = self
            .authorized_library_ids(actor, None, LibraryPermission::ManageTitles)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        let requestable_library_ids = self
            .authorized_library_ids(actor, None, LibraryPermission::Request)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        if manageable_library_ids.is_empty() && requestable_library_ids.is_empty() {
            return Ok(Vec::new());
        }

        let target_len = if limit == 0 { 100 } else { limit.min(500) };
        let mut page_filter = DomainEventFilter {
            event_types: Some(media_request_lifecycle_event_types()),
            after_sequence: Some(after_sequence),
            limit: 500,
            ..DomainEventFilter::default()
        };
        let mut visible = Vec::new();

        loop {
            let events = self
                .services
                .events
                .domain_events
                .list(&page_filter)
                .await?;
            if events.is_empty() {
                break;
            }

            let next_sequence = events.last().map(|event| event.sequence);
            let batch_len = events.len();
            for event in events {
                let Some(library_id) = media_request_lifecycle_event_library_id(&event) else {
                    continue;
                };
                let is_manageable = manageable_library_ids.contains(library_id);
                let is_owned_request = requestable_library_ids.contains(library_id)
                    && self
                        .media_request_event_belongs_to_actor(actor, &event)
                        .await?;
                if is_manageable || is_owned_request {
                    visible.push(event);
                    if visible.len() >= target_len {
                        return Ok(visible);
                    }
                }
            }

            if batch_len < 500 {
                break;
            }

            page_filter.after_sequence = next_sequence;
        }

        Ok(visible)
    }

    async fn load_manageable_pending_media_request(
        &self,
        actor: &User,
        request_id: &str,
    ) -> AppResult<MediaRequest> {
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::ID_REQUIRED,
                "media request id is required",
            ));
        }

        let request = self
            .services
            .catalog
            .media_requests
            .get(request_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::RESOURCE_NOT_FOUND,
                    "media request not found",
                )
            })?;
        if request.status != MediaRequestStatus::Pending {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::NO_LONGER_PENDING,
                "media request is no longer pending",
            ));
        }

        self.require_library_permission(
            actor,
            &request.library_id,
            LibraryPermission::ManageTitles,
        )
        .await?;
        Ok(request)
    }

    /// fork (P59): the requester's pending request, or, for someone who is
    /// not a requester on it, a pending request they may manage. The flag is
    /// true on the manager's path. Anyone else keeps the requester's refusal.
    async fn load_editable_pending_media_request(
        &self,
        actor: &User,
        request_id: &str,
    ) -> AppResult<(MediaRequest, bool)> {
        match self
            .load_requester_pending_media_request(actor, request_id)
            .await
        {
            Err(error @ (AppError::Unauthorized(_) | AppError::UnauthorizedReason { .. })) => {
                let manages = match self
                    .services
                    .catalog
                    .media_requests
                    .get(request_id.trim())
                    .await?
                {
                    Some(request) => {
                        self.has_library_permission(
                            actor,
                            &request.library_id,
                            LibraryPermission::ManageTitles,
                        )
                        .await?
                    }
                    None => false,
                };
                if !manages {
                    return Err(error);
                }
                self.load_manageable_pending_media_request(actor, request_id)
                    .await
                    .map(|request| (request, true))
            }
            other => other.map(|request| (request, false)),
        }
    }

    async fn load_requester_pending_media_request(
        &self,
        actor: &User,
        request_id: &str,
    ) -> AppResult<MediaRequest> {
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::ID_REQUIRED,
                "media request id is required",
            ));
        }

        let request = self
            .services
            .catalog
            .media_requests
            .get(request_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::media_requests::RESOURCE_NOT_FOUND,
                    "media request not found",
                )
            })?;

        self.require_own_request_permission(actor, &request.library_id)
            .await?;

        if !request
            .requesters
            .iter()
            .any(|requester| requester.user_id == actor.id)
        {
            return Err(AppError::unauthorized_reason(
                crate::error_reasons::media_requests::DO_NOT_OWN_MEDIA_REQUEST,
                "You do not own this media request".to_string(),
            ));
        }

        if request.status != MediaRequestStatus::Pending {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::NO_LONGER_PENDING,
                "media request is no longer pending",
            ));
        }

        Ok(request)
    }

    async fn media_request_event_belongs_to_actor(
        &self,
        actor: &User,
        event: &DomainEvent,
    ) -> AppResult<bool> {
        let Some(request_id) = media_request_lifecycle_event_request_id(event) else {
            return Ok(false);
        };
        let Some(request) = self.services.catalog.media_requests.get(request_id).await? else {
            return Ok(false);
        };
        Ok(request
            .requesters
            .iter()
            .any(|requester| requester.user_id == actor.id))
    }

    async fn ensure_request_subject_is_not_in_library(
        &self,
        library_id: &str,
        facet: MediaFacet,
        external_ids: &[ExternalId],
    ) -> AppResult<()> {
        for (source, values) in group_external_id_values_by_source(external_ids) {
            let existing = self
                .services
                .catalog
                .titles
                .list_existing_external_ids_in_library_and_facet(
                    library_id,
                    facet.clone(),
                    &source,
                    &values,
                )
                .await?;
            if !existing.is_empty() {
                return Err(AppError::validation_refused(
                    crate::error_reasons::media_requests::TITLE_ALREADY_EXISTS_TARGET_LIBRARY,
                    "title already exists in the target library",
                ));
            }
        }
        Ok(())
    }

    pub(crate) async fn request_quality_profile_snapshot_for_submission(
        &self,
        library: &Library,
        requested_quality_profile_id: Option<String>,
    ) -> AppResult<(String, String)> {
        let settings = self
            .effective_request_quality_profile_settings_for_library(library)
            .await?;
        let requested_quality_profile_id = normalized_optional_string(requested_quality_profile_id)
            .unwrap_or_else(|| settings.default_profile_id.clone());
        if !settings
            .profile_ids
            .iter()
            .any(|profile_id| profile_id == &requested_quality_profile_id)
        {
            return Err(AppError::validation_refused(
                crate::error_reasons::media_requests::REQUESTED_QUALITY_PROFILE_NOT_ALLOWED_LIBRARY,
                "requested quality profile is not allowed for this library",
            ));
        }

        self.quality_profile_snapshot(&requested_quality_profile_id)
            .await
    }

    async fn quality_profile_snapshot(
        &self,
        quality_profile_id: &str,
    ) -> AppResult<(String, String)> {
        let quality_profile_id = normalized_optional_string(Some(quality_profile_id.to_string()))
            .ok_or_else(|| {
            AppError::validation_refused(
                crate::error_reasons::media_requests::QUALITY_PROFILE_ID_REQUIRED,
                "quality profile id is required",
            )
        })?;
        let profile_settings = self.load_quality_profile_settings().await?;
        let profile = crate::settings::runtime::quality_profile_by_id(
            &profile_settings.profiles,
            &quality_profile_id,
        )?
        .ok_or_else(|| {
            AppError::validation_refused(
                crate::error_reasons::media_requests::QUALITY_PROFILE_UNKNOWN,
                format!("unknown quality profile {quality_profile_id}"),
            )
        })?;
        Ok((profile.id.clone(), profile.name.clone()))
    }
}

pub(crate) fn normalize_media_request_external_ids(
    external_ids: Vec<ExternalId>,
) -> AppResult<Vec<ExternalId>> {
    let mut seen = BTreeSet::new();
    for external_id in external_ids {
        let source = external_id.source.trim().to_ascii_lowercase();
        let value = external_id.value.trim().to_string();
        if source.is_empty() || value.is_empty() {
            continue;
        }
        seen.insert((source, value));
    }

    Ok(seen
        .into_iter()
        .map(|(source, value)| ExternalId::new(source, value))
        .collect())
}

/// Reason recorded on claims released because their request was canceled.
pub const CLAIM_RELEASE_REQUEST_CANCELED: &str = "request_canceled";
/// Reason recorded on claims released because their request was rejected.
pub const CLAIM_RELEASE_REQUEST_REJECTED: &str = "request_rejected";

/// The evaluation view of a stored request, so submit and edit judge exactly
/// what was written rather than what the caller happened to pass in.
pub(crate) fn request_draft_from_media_request(
    request: &MediaRequest,
) -> crate::request_rules::RequestDraft {
    crate::request_rules::RequestDraft {
        facet: request.facet.clone(),
        title: request.title.clone(),
        year: request.year,
        external_ids: request.external_ids.clone(),
        identity_fingerprint: request.identity_fingerprint.clone(),
        quality_profile_id: request.requested_quality_profile_id.clone(),
        quality_profile_name: request.requested_quality_profile_name.clone(),
        monitor_type: request.requested_monitor_type.clone(),
        monitor_selection: request.requested_monitor_selection.clone(),
        requested_lease_days: request.requested_lease_days,
        origin: request.origin.clone(),
        list_rank: None,
    }
}

/// The submit-time view of a request before its row is inserted. Keeping this
/// separate from [`request_draft_from_media_request`] lets evaluation read the
/// same history snapshot as preflight while retaining the generated request id
/// for its decision trace.
fn request_draft_from_new_media_request(
    request: &crate::ports::NewMediaRequest,
    list_rank: Option<i64>,
) -> crate::request_rules::RequestDraft {
    crate::request_rules::RequestDraft {
        facet: request.facet.clone(),
        title: request.title.clone(),
        year: request.year,
        external_ids: request.external_ids.clone(),
        identity_fingerprint: request.identity_fingerprint.clone(),
        quality_profile_id: request.requested_quality_profile_id.clone(),
        quality_profile_name: request.requested_quality_profile_name.clone(),
        monitor_type: request.requested_monitor_type.clone(),
        monitor_selection: request.requested_monitor_selection.clone(),
        requested_lease_days: request.requested_lease_days,
        origin: request.origin.clone(),
        list_rank,
    }
}

/// The lease for one request: a dormant `retain_until` whose window starts at
/// the title's first import. A request approved without a lease, or with a
/// zero-day one, has no time to delete, so it gets no claim.
fn new_request_lifecycle_claim(
    request_id: &str,
    title_id: &str,
    library_id: &str,
    lease_days: Option<i64>,
    created_by: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<LifecycleClaim> {
    let lease_days = lease_days.filter(|days| *days > 0)?;
    Some(LifecycleClaim {
        id: Id::new().0,
        title_id: title_id.to_string(),
        library_id: library_id.to_string(),
        producer: LifecycleClaimProducer::RequestLease,
        producer_ref: Some(request_id.to_string()),
        kind: LifecycleClaimKind::RetainUntil,
        state: LifecycleClaimState::Dormant,
        duration_days: Some(lease_days),
        starts_at: None,
        expires_at: None,
        created_by: Some(created_by.to_string()),
        created_at: now,
        updated_at: now,
        released_reason: None,
    })
}

/// Overwrite the provenance fields the stored row cannot yet carry — at submit
/// time the verdict is newer than the row it is about.
fn apply_decision_provenance(
    data: &mut MediaRequestResolvedEventData,
    provenance: &RequestDecisionProvenance,
    approved_lease_days: Option<i64>,
) {
    data.decided_by_rule_set_ids = provenance.decided_by_rule_set_ids.clone();
    data.decision_reason_codes = provenance.reason_codes.clone();
    data.policy_tags = provenance.policy_tags.clone();
    data.approved_lease_days = approved_lease_days;
}

pub(crate) fn media_request_identity_fingerprint(external_ids: &[ExternalId]) -> String {
    crate::helpers::blake3_identity_hex(
        crate::helpers::HashDomain::MediaRequestIdentity,
        external_ids
            .iter()
            .map(|external_id| format!("{}:{}", external_id.source, external_id.value))
            .collect::<Vec<_>>()
            .join("|"),
    )
}

fn media_request_lifecycle_event_types() -> Vec<DomainEventType> {
    vec![
        DomainEventType::MediaRequestSubmitted,
        DomainEventType::MediaRequestUpdated,
        DomainEventType::MediaRequestReopened,
        DomainEventType::MediaRequestApproved,
        DomainEventType::MediaRequestRejected,
        DomainEventType::MediaRequestCanceled,
    ]
}

fn media_request_lifecycle_event_request_id(event: &DomainEvent) -> Option<&str> {
    match &event.payload {
        DomainEventPayload::MediaRequestSubmitted(data)
        | DomainEventPayload::MediaRequestUpdated(data)
        | DomainEventPayload::MediaRequestReopened(data) => Some(data.request_id.as_str()),
        DomainEventPayload::MediaRequestApproved(data)
        | DomainEventPayload::MediaRequestRejected(data)
        | DomainEventPayload::MediaRequestCanceled(data) => Some(data.request_id.as_str()),
        _ => None,
    }
}

fn media_request_lifecycle_event_library_id(event: &DomainEvent) -> Option<&str> {
    match &event.payload {
        DomainEventPayload::MediaRequestSubmitted(data)
        | DomainEventPayload::MediaRequestUpdated(data)
        | DomainEventPayload::MediaRequestReopened(data) => Some(data.library_id.as_str()),
        DomainEventPayload::MediaRequestApproved(data)
        | DomainEventPayload::MediaRequestRejected(data)
        | DomainEventPayload::MediaRequestCanceled(data) => Some(data.library_id.as_str()),
        _ => None,
    }
}

fn group_external_id_values_by_source(external_ids: &[ExternalId]) -> Vec<(String, Vec<String>)> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<String>>::new();
    for external_id in external_ids {
        grouped
            .entry(external_id.source.clone())
            .or_default()
            .push(external_id.value.clone());
    }
    grouped.into_iter().collect()
}

fn is_smg_request_correlation_external_id(external_id: &ExternalId) -> bool {
    matches!(external_id.source.as_str(), "tvdb" | "imdb" | "tmdb")
}

fn movie_title_ref_from_external_ids(external_ids: &[ExternalId]) -> Option<crate::MovieTitleRef> {
    let external_id = |source: &str| {
        external_ids
            .iter()
            .find(|external_id| external_id.source.eq_ignore_ascii_case(source))
            .map(|external_id| external_id.value.trim())
            .filter(|value| !value.is_empty())
    };
    let movie_ref = crate::MovieTitleRef {
        smg_id: external_id("smg").and_then(|value| value.parse().ok()),
        tvdb_id: external_id("tvdb").and_then(|value| value.parse().ok()),
        tmdb_id: external_id("tmdb").and_then(|value| value.parse().ok()),
        imdb_id: external_id("imdb").map(str::to_string),
    };
    (movie_ref.smg_id.is_some()
        || movie_ref.tvdb_id.is_some()
        || movie_ref.tmdb_id.is_some()
        || movie_ref.imdb_id.is_some())
    .then_some(movie_ref)
}

/// The identity a series (or anime) request names, read in the order SMG
/// title id, TVDB id, TMDB id, IMDb id. TMDB and IMDb ids kinded as something
/// other than a series (an anime request can carry its movies' ids) are not
/// the series' own.
fn series_title_ref_from_external_ids(
    external_ids: &[ExternalId],
) -> Option<crate::SeriesTitleRef> {
    let external_id = |source: &str| {
        let series_only = matches!(source, "tmdb" | "imdb");
        external_ids
            .iter()
            .find(|external_id| {
                external_id.source.trim().eq_ignore_ascii_case(source)
                    && (!series_only
                        || external_id.kind.as_deref().is_none_or(|kind| {
                            let kind = kind.trim();
                            kind.is_empty() || kind.eq_ignore_ascii_case("series")
                        }))
            })
            .map(|external_id| external_id.value.trim())
            .filter(|value| !value.is_empty())
    };
    let series_ref = crate::SeriesTitleRef {
        smg_id: external_id("smg").and_then(|value| value.parse().ok()),
        tvdb_id: external_id("tvdb").and_then(|value| value.parse().ok()),
        tmdb_id: external_id("tmdb").and_then(|value| value.parse().ok()),
        imdb_id: external_id("imdb").map(str::to_string),
    };
    (series_ref.smg_id.is_some()
        || series_ref.tvdb_id.is_some()
        || series_ref.tmdb_id.is_some()
        || series_ref.imdb_id.is_some())
    .then_some(series_ref)
}

#[derive(Clone, Debug)]
pub(crate) struct MediaRequestMetadataEnrichment {
    pub(crate) external_ids: Vec<ExternalId>,
    pub(crate) poster_url: Option<String>,
    pub(crate) background_url: Option<String>,
    pub(crate) overview: Option<String>,
    pub(crate) rating_summary: TitleRatingSummary,
    /// Every fact the request rule surface can read, captured at enrichment time (FR-030).
    pub(crate) snapshot: MediaRequestMetadataSnapshot,
}

impl MediaRequestMetadataEnrichment {
    /// The enrichment we fall back to when SMG could not be reached or the subject could not be
    /// identified. It keeps today's behaviour for poster/overview/ratings (all absent, so the
    /// caller's own input wins) and says so explicitly in the snapshot.
    fn unavailable(facet: &MediaFacet, external_ids: Vec<ExternalId>, reason: &str) -> Self {
        let mut snapshot = MediaRequestMetadataSnapshot::unavailable(reason);
        snapshot.captured_at = Some(Utc::now());
        Self {
            external_ids: unconfirmed_request_external_ids(facet, external_ids),
            poster_url: None,
            background_url: None,
            overview: None,
            rating_summary: TitleRatingSummary::default(),
            snapshot,
        }
    }
}

/// fork (P64 review): a requester's ids SMG did not confirm, cut to the one
/// that names the subject (`request_deciding_id`). Every id persisted on a
/// request reaches its library title on approval, and title lookups match on
/// any one id.
fn unconfirmed_request_external_ids(
    facet: &MediaFacet,
    external_ids: Vec<ExternalId>,
) -> Vec<ExternalId> {
    scryer_domain::request_deciding_id(facet, &external_ids)
        .map(|id| vec![id])
        .unwrap_or(external_ids)
}

/// Cache key for one enrichment: the facet plus the request's normalized external identifiers.
/// Sorted and joined so two drafts naming the same subject in a different order share one entry.
pub(crate) fn media_request_enrichment_cache_key(
    facet: &MediaFacet,
    external_ids: &[ExternalId],
) -> String {
    let mut parts = external_ids
        .iter()
        .map(|external_id| {
            format!(
                "{}={}",
                external_id.source.trim().to_ascii_lowercase(),
                external_id.value.trim()
            )
        })
        .collect::<Vec<_>>();
    parts.sort();
    parts.dedup();
    format!("{}|{}", facet.as_str(), parts.join(","))
}

impl AppUseCase {
    /// Enrich a request draft, reading through the in-process enrichment cache.
    ///
    /// Pre-flight evaluation and the eventual submit both go through here, so a requester who
    /// previews a decision and then submits it is judged against **one** SMG read (FR-021) — and
    /// SMG sees one call, not one per keystroke-debounce.
    pub(crate) async fn enrich_request_draft(
        &self,
        facet: &MediaFacet,
        external_ids: Vec<ExternalId>,
    ) -> MediaRequestMetadataEnrichment {
        let key = media_request_enrichment_cache_key(facet, &external_ids);
        if let Some(cached) = self.runtime.catalog.media_request_enrichment.get(&key) {
            return (*cached).clone();
        }
        let enrichment = self
            .enrich_media_request_metadata(facet, external_ids)
            .await;
        // Failures are cached too, and deliberately: a preview that said "metadata unavailable —
        // will need approval" must not become an auto-approval seconds later just because the
        // submit happened to catch SMG on a good beat. FR-021 is about agreement, not optimism.
        self.runtime
            .catalog
            .media_request_enrichment
            .insert(key, std::sync::Arc::new(enrichment.clone()));
        enrichment
    }

    async fn enrich_media_request_metadata(
        &self,
        facet: &MediaFacet,
        external_ids: Vec<ExternalId>,
    ) -> MediaRequestMetadataEnrichment {
        let language = self.metadata_language().await;
        // The `MovieMetadata` the movie paths already fetched, kept so the snapshot is built from
        // the same read the hydration used instead of asking SMG a second time.
        let mut raw_movie: Option<(MovieMetadata, &'static str)> = None;
        let result = match facet {
            MediaFacet::Movie => {
                let Some(movie_ref) = movie_title_ref_from_external_ids(&external_ids) else {
                    return MediaRequestMetadataEnrichment::unavailable(
                        facet,
                        external_ids,
                        "movie_subject_unidentifiable",
                    );
                };
                match self
                    .get_movie_titles_for_current_release_market(
                        std::slice::from_ref(&movie_ref),
                        &language,
                    )
                    .await
                {
                    Ok(result) => result
                        .by_ref_index
                        .get(&0)
                        .cloned()
                        .map(|movie| {
                            raw_movie = Some((movie.clone(), "smg_titles"));
                            crate::catalog::facets::handler::movie_to_hydration_result(
                                movie, &language,
                            )
                        })
                        .ok_or_else(|| {
                            AppError::not_found_reason(crate::error_reasons::media_requests::MOVIE_METADATA_RESPONSE_MISSING_TITLE_NOT_FOUND, "movie metadata response missing title".to_string())
                        }),
                    Err(error) => Err(error),
                }
            }
            MediaFacet::Series | MediaFacet::Anime => {
                let Some(mut series_ref) = series_title_ref_from_external_ids(&external_ids) else {
                    return MediaRequestMetadataEnrichment::unavailable(
                        facet,
                        external_ids,
                        "series_subject_unidentifiable",
                    );
                };
                let Some(handler) = self.facet_registry.get(facet) else {
                    tracing::warn!(
                        smg_id = ?series_ref.smg_id,
                        tvdb_id = ?series_ref.tvdb_id,
                        facet = facet.as_str(),
                        "failed to enrich media request external IDs because facet handler is missing"
                    );
                    return MediaRequestMetadataEnrichment::unavailable(
                        facet,
                        external_ids,
                        "facet_handler_missing",
                    );
                };
                let gateway = self.services.library.metadata_gateway.as_ref();
                if series_ref.smg_id.is_none() && series_ref.tvdb_id.is_none() {
                    // Only provider ids SMG may not hold yet (TMDB, IMDb): let
                    // SMG resolve and, when it can, create the series, the way
                    // list imports do, then address it by its SMG title id.
                    match gateway
                        .resolve_titles(
                            &[crate::lists::gateway::title_ref(&external_ids)],
                            crate::lists::gateway::gateway_kind(facet),
                            true,
                        )
                        .await
                    {
                        Ok(resolutions) => {
                            series_ref.smg_id = resolutions
                                .into_iter()
                                .find(|resolution| resolution.ref_index == 0 && resolution.resolved)
                                .and_then(|resolution| resolution.smg_id);
                        }
                        Err(error) => {
                            tracing::debug!(
                                error = %error,
                                facet = facet.as_str(),
                                "media request series could not be resolved by provider id"
                            );
                        }
                    }
                }
                handler
                    .hydrate_series_metadata(gateway, &series_ref, &language)
                    .await
            }
        };
        match result {
            Ok(result) => {
                let captured_at = Utc::now();
                let overview = normalized_optional_string(result.metadata_update.overview.clone());
                let poster_url =
                    normalized_optional_string(result.metadata_update.poster_url.clone());
                let background_url =
                    normalized_optional_string(result.metadata_update.background_url.clone());
                let rating_summary = result.metadata_update.ratings.clone().unwrap_or_default();
                let snapshot = match (&raw_movie, &result.raw_series) {
                    (Some((movie, source)), _) => {
                        let mut snapshot =
                            MediaRequestMetadataSnapshot::from_movie(movie, captured_at);
                        snapshot.source = Some((*source).to_string());
                        snapshot
                    }
                    (None, Some(series)) => {
                        MediaRequestMetadataSnapshot::from_series(series, captured_at)
                    }
                    // Hydration succeeded but carried no raw metadata for this facet. That is a
                    // wiring fault, not an SMG answer, so it is partial rather than empty.
                    (None, None) => {
                        tracing::warn!(
                            facet = facet.as_str(),
                            "media request hydration returned no raw metadata for the snapshot"
                        );
                        let mut snapshot =
                            MediaRequestMetadataSnapshot::unavailable("raw_metadata_absent");
                        snapshot.captured_at = Some(captured_at);
                        snapshot
                    }
                };
                // fork (P64 review): only the ids SMG returned for the subject
                // are kept; the requester's own are unproven and, on a title
                // made from the request, would hold other titles. A hydration
                // carrying no ranked id keeps the requester's deciding one.
                let hydrated = normalize_media_request_external_ids(
                    crate::catalog::facets::handler::external_ids_from_hydration_metadata(
                        Vec::new(),
                        &result.metadata_update,
                    ),
                )
                .unwrap_or_default();
                let external_ids = if scryer_domain::request_deciding_id(facet, &hydrated).is_some()
                {
                    hydrated
                } else {
                    unconfirmed_request_external_ids(facet, external_ids)
                };
                MediaRequestMetadataEnrichment {
                    external_ids,
                    poster_url,
                    background_url,
                    overview,
                    rating_summary,
                    snapshot,
                }
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    facet = facet.as_str(),
                    "failed to enrich media request external IDs from hydrated metadata"
                );
                MediaRequestMetadataEnrichment::unavailable(
                    facet,
                    external_ids,
                    "enrichment_failed",
                )
            }
        }
    }
}

fn media_request_resolved_event_data(
    request: &MediaRequest,
    created_title_id: Option<String>,
    approved_quality_profile_id: Option<String>,
    approved_quality_profile_name: Option<String>,
) -> MediaRequestResolvedEventData {
    MediaRequestResolvedEventData {
        request_id: request.id.clone(),
        library_id: request.library_id.clone(),
        facet: request.facet.clone(),
        title_name: request.title.clone(),
        external_ids: request.external_ids.clone(),
        created_title_id,
        requested_quality_profile_id: request.requested_quality_profile_id.clone(),
        requested_quality_profile_name: request.requested_quality_profile_name.clone(),
        requested_monitor_type: request.requested_monitor_type.clone(),
        approved_quality_profile_id,
        approved_quality_profile_name,
        decided_by_rule_set_ids: request.decided_by_rule_set_ids.clone(),
        decision_reason_codes: Vec::new(),
        approved_lease_days: request.approved_lease_days,
        policy_tags: request.policy_tags.clone(),
    }
}

fn media_request_submitted_event_data(
    request: &MediaRequest,
    requested_quality_profile_id: Option<String>,
    requested_quality_profile_name: Option<String>,
    requested_monitor_type: Option<String>,
) -> MediaRequestSubmittedEventData {
    MediaRequestSubmittedEventData {
        request_id: request.id.clone(),
        library_id: request.library_id.clone(),
        facet: request.facet.clone(),
        title_name: request.title.clone(),
        external_ids: request.external_ids.clone(),
        poster_url: request.poster_url.clone(),
        year: request.year,
        requested_quality_profile_id,
        requested_quality_profile_name,
        requested_monitor_type,
        requested_lease_days: request.requested_lease_days,
    }
}

fn media_request_to_new_title(
    request: &MediaRequest,
    quality_profile_id: Option<&str>,
    monitor_type: Option<&str>,
    policy_tags: &[String],
) -> NewTitle {
    let monitored = monitor_type.map(monitor_type_to_monitored).unwrap_or(true);
    let mut tags = quality_profile_id
        .map(|profile_id| format!("{TITLE_QUALITY_PROFILE_TAG_PREFIX}{profile_id}"))
        .into_iter()
        .collect::<Vec<_>>();
    if let Some(monitor_type) = monitor_type {
        tags.push(format!("{TITLE_MONITOR_TYPE_TAG_PREFIX}{monitor_type}"));
    }
    if request.is_list_series_movie() {
        // The request's facts and user tags describe the selected movie, not
        // the series container. Hydration supplies the parent's own metadata.
        return NewTitle {
            name: request.title.clone(),
            facet: request.facet.clone(),
            monitored,
            tags,
            external_ids: request.external_ids.clone(),
            ..NewTitle::default()
        };
    }
    // Policy and approver tags are plain labels beside the structured
    // `scryer:`-prefixed ones. The tag validator refuses that prefix, so a rule
    // can never mint a tag the resolver would read as a quality profile or a
    // monitor type. Both have already been reduced to registry-defined labels
    // upstream — policy tags when the evaluation produced them, an approver's
    // own list by `require_registered_title_tags` — so title creation's own
    // registry gate cannot refuse them here.
    for tag in policy_tags {
        let tag = tag.trim();
        if !tag.is_empty() && !tags.iter().any(|existing| existing == tag) {
            tags.push(tag.to_string());
        }
    }

    NewTitle {
        name: request.title.clone(),
        facet: request.facet.clone(),
        monitored,
        tags,
        external_ids: request.external_ids.clone(),
        root_folder_id: None,
        min_availability: None,
        poster_url: request.poster_url.clone(),
        year: request.year,
        overview: request.overview.clone(),
        sort_title: request.sort_title.clone(),
        slug: request.slug.clone(),
        runtime_minutes: request.runtime_minutes,
        language: request.language.clone(),
        content_status: request.content_status.clone(),
    }
}

pub(crate) fn normalize_requested_monitor_type(
    facet: &MediaFacet,
    value: Option<String>,
) -> AppResult<Option<String>> {
    // No requested monitor type means the title gets the default monitoring,
    // not a narrower pick the requester never made.
    let Some(value) = normalized_optional_string(value) else {
        return Ok(None);
    };
    let normalized = value
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '-' && *ch != '_')
        .collect::<String>()
        .to_ascii_lowercase();
    match normalized.as_str() {
        MONITOR_TYPE_ADVANCED if *facet == MediaFacet::Movie => Err(AppError::validation_refused(crate::error_reasons::media_requests::ADVANCED_MONITORING_ONLY_VALID_SERIES_ANIME_TITLES, "advanced monitoring is only valid for series and anime titles")),
        "monitored"
        | "unmonitored"
        | "futureepisodes"
        | "missingandfutureepisodes"
        | "allepisodes"
        | "none"
        | MONITOR_TYPE_ADVANCED => Ok(Some(normalized)),
        _ => Err(AppError::validation_refused(crate::error_reasons::media_requests::REQUEST_MONITOR_TYPE_UNSUPPORTED, format!(
            "unsupported request monitor type {value}"
        ))),
    }
}

/// Advanced monitoring requires an explicit, non-empty selection; every other
/// monitor type drops whatever selection was supplied.
// fork: parity net seam (tests/parity_requests/requests.rs)
pub fn normalize_requested_monitor_selection(
    monitor_type: Option<&str>,
    selection: Option<MonitorSelection>,
) -> AppResult<Option<MonitorSelection>> {
    if monitor_type != Some(MONITOR_TYPE_ADVANCED) {
        return Ok(None);
    }
    let selection = selection
        .map(|selection| selection.normalized())
        .filter(|selection| !selection.is_empty())
        .ok_or_else(|| {
            AppError::validation_refused(
                crate::error_reasons::media_requests::MONITORING_TARGET_REQUIRED,
                "advanced monitoring requires at least one season or series movie",
            )
        })?;
    Ok(Some(selection))
}

/// fork (P69 review): `request` as the approval monitors it. The pending rows
/// an approval settles (`resolve_pending_overlapping`) are judged by the
/// approved type and picks (`request_resolution_settles`), so an approver who
/// narrows a request leaves the rows it no longer covers pending.
fn request_as_approved(
    request: &MediaRequest,
    monitor_type: Option<&str>,
    selection: Option<&MonitorSelection>,
) -> MediaRequest {
    MediaRequest {
        requested_monitor_type: monitor_type.map(str::to_string),
        requested_monitor_selection: selection.cloned(),
        ..request.clone()
    }
}

pub(crate) fn monitor_type_to_monitored(value: &str) -> bool {
    !matches!(value, "none" | "unmonitored")
}

fn normalized_optional_string(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}
