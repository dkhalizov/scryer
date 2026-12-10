//! fork (P83): bring Seerr's request history onto titles the import already
//! put in the library, so `requested` and the requester facts match what
//! Seerr knew. Read once from Seerr API v1 (`GET /api/v1/request`, the same
//! in Overseerr, Jellyseerr and Seerr); nothing is written back to Seerr.
//!
//! Decisions (D138): requests Seerr approved (APPROVED 2, FAILED 4,
//! COMPLETED 5) are imported; PENDING 1 and DECLINED 3 never make a title
//! requested. Movies match by TMDB id, series by TVDB id then TMDB id (series
//! and anime facets). All requests for one title fold into one approved
//! request: the oldest Seerr request gives the submitter and dates, later
//! requesters join it. The requester maps by a verified Plex or Jellyfin/Emby
//! link id; a Plex or Jellyfin/Emby username counts only when Seerr has no id
//! for that provider and the verified link of the same provider has none
//! either; else the calling admin. Seerr's own `username` and `email` are
//! chosen by its users, so they never map to a Scryer account.
//!
//! The API key is sent in the `X-Api-Key` header only: it is never stored,
//! logged, or put in an error.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use scryer_domain::{
    AppPermission, ExternalAccountProvider, ExternalAccountStatus, ExternalId, Id, MediaFacet,
    MediaRequestOrigin, Title, User,
};
use serde::{Deserialize, Deserializer};

use crate::{AppError, AppResult, AppUseCase, ImportedMediaRequest, NewMediaRequest};

const PAGE_SIZE: usize = 100;
/// Seerr `MediaRequestStatus` values that mean the request was approved.
const APPROVED_STATUSES: [i64; 3] = [2, 4, 5];

/// What one import did. Titles count once; the other two count Seerr requests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeerrRequestImportReport {
    /// Titles that got their request.
    pub imported: u64,
    /// Titles that already had a request (an earlier import, or a real one).
    pub skipped_existing: u64,
    /// Approved Seerr requests whose title is not in the library.
    pub unmatched_title: u64,
    /// Matched Seerr requests whose requester mapped to no Scryer user and
    /// were filed under the calling admin.
    pub requester_fallback: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrPage {
    page_info: SeerrPageInfo,
    results: Vec<SeerrRequest>,
}

#[derive(Deserialize)]
struct SeerrPageInfo {
    /// Total matching requests across every page.
    results: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrRequest {
    id: i64,
    status: i64,
    #[serde(rename = "type")]
    kind: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    media: SeerrMedia,
    requested_by: Option<SeerrUser>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrMedia {
    #[serde(default, deserialize_with = "lenient_id")]
    tmdb_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_id")]
    tvdb_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrUser {
    #[serde(default, deserialize_with = "lenient_id")]
    plex_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_id")]
    jellyfin_user_id: Option<String>,
    plex_username: Option<String>,
    jellyfin_username: Option<String>,
}

/// Ids arrive as numbers, strings or null depending on the column and fork.
fn lenient_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(
        match Option::<serde_json::Value>::deserialize(deserializer)? {
            Some(serde_json::Value::Number(number)) => Some(number.to_string()),
            Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                Some(text.trim().to_string())
            }
            _ => None,
        },
    )
}

async fn fetch_seerr_requests(base_url: &str, api_key: &str) -> AppResult<Vec<SeerrRequest>> {
    let url = scryer_outbound_http::validate_operator_http_url(base_url.trim(), "Seerr base URL")
        .map_err(|error| {
        AppError::validation_refused(
            crate::error_reasons::external_import::SOURCE_URL_INVALID,
            error.to_string(),
        )
    })?;
    let base = url.as_str().trim_end_matches('/').to_string();
    let client = scryer_outbound_http::external_arr_reqwest_client();
    let mut requests = Vec::new();
    loop {
        let endpoint = format!(
            "{base}/api/v1/request?take={PAGE_SIZE}&skip={}",
            requests.len()
        );
        let response = client
            .get(&endpoint)
            .header("X-Api-Key", api_key)
            .send()
            .await
            .map_err(|error| AppError::Repository(format!("Seerr request list failed: {error}")))?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(AppError::Repository("Seerr rejected the API key".into()));
        }
        if !status.is_success() {
            return Err(AppError::Repository(format!(
                "Seerr request list {endpoint} returned status {status}"
            )));
        }
        let page: SeerrPage = response.json().await.map_err(|error| {
            AppError::Repository(format!("Seerr request list was not readable: {error}"))
        })?;
        let read = page.results.len();
        requests.extend(page.results);
        if read == 0 || requests.len() >= page.page_info.results {
            return Ok(requests);
        }
    }
}

/// Scryer user ids keyed by Seerr's ways of naming a person.
#[derive(Default)]
struct RequesterIndex {
    plex: HashMap<String, String>,
    jellyfin: HashMap<String, String>,
    plex_names: HashMap<String, String>,
    jellyfin_names: HashMap<String, String>,
}

impl RequesterIndex {
    fn find(&self, user: &SeerrUser) -> Option<String> {
        let linked = user
            .plex_id
            .as_ref()
            .and_then(|id| self.plex.get(id))
            .or_else(|| {
                user.jellyfin_user_id
                    .as_ref()
                    .and_then(|id| self.jellyfin.get(id))
            });
        let by_name = |name: &Option<String>, names: &HashMap<String, String>| {
            name.as_ref()
                .and_then(|name| names.get(&name.trim().to_lowercase()))
                .cloned()
        };
        // A name counts only where Seerr has no id for that provider; an id that
        // matched no link above must not be rescued by a lookalike name.
        linked
            .cloned()
            .or_else(|| {
                user.plex_id
                    .is_none()
                    .then(|| by_name(&user.plex_username, &self.plex_names))
                    .flatten()
            })
            .or_else(|| {
                user.jellyfin_user_id
                    .is_none()
                    .then(|| by_name(&user.jellyfin_username, &self.jellyfin_names))
                    .flatten()
            })
    }
}

impl AppUseCase {
    async fn seerr_requester_index(&self) -> AppResult<RequesterIndex> {
        let users = self.services.identity.users.list_all().await?;
        let mut index = RequesterIndex::default();
        let user_ids: Vec<String> = users.into_iter().map(|user| user.id).collect();
        let accounts = self
            .services
            .identity
            .external_accounts
            .list_by_user_ids(&user_ids)
            .await?;
        // Verified links only, as the request-rule facts read them.
        for account in accounts.into_iter().filter(|account| {
            account.status == ExternalAccountStatus::Active && account.verified_at.is_some()
        }) {
            if let Some(external_id) = account.external_user_id.clone() {
                let by_provider = match account.provider {
                    ExternalAccountProvider::Plex => &mut index.plex,
                    ExternalAccountProvider::Jellyfin | ExternalAccountProvider::Emby => {
                        &mut index.jellyfin
                    }
                };
                by_provider
                    .entry(external_id)
                    .or_insert_with(|| account.user_id.clone());
            }
            // Same-provider names only, and only for links without an external id (a
            // link with one is matched by id above): a name another provider or Seerr
            // itself lets a user pick must not reach someone's account.
            if account.external_user_id.is_some() {
                continue;
            }
            let names = match account.provider {
                ExternalAccountProvider::Plex => &mut index.plex_names,
                ExternalAccountProvider::Jellyfin | ExternalAccountProvider::Emby => {
                    &mut index.jellyfin_names
                }
            };
            names
                .entry(account.username.trim().to_lowercase())
                .or_insert(account.user_id);
        }
        Ok(index)
    }

    async fn seerr_request_title(&self, request: &SeerrRequest) -> AppResult<Option<Title>> {
        let titles = &self.services.catalog.titles;
        let lookups: Vec<(&[MediaFacet], &str, &Option<String>)> = if request.kind == "movie" {
            vec![(&[MediaFacet::Movie], "tmdb", &request.media.tmdb_id)]
        } else {
            let tv: &[MediaFacet] = &[MediaFacet::Series, MediaFacet::Anime];
            vec![
                (tv, "tvdb", &request.media.tvdb_id),
                (tv, "tmdb", &request.media.tmdb_id),
            ]
        };
        for (facets, source, value) in lookups {
            let Some(value) = value else { continue };
            // TMDB reuses a number for a movie and a series, and an anime
            // title also carries its movies' TMDB ids, so TMDB is kinded.
            let id = match (source, request.kind.as_str()) {
                ("tmdb", "movie") => ExternalId::with_kind(source, "movie", value),
                ("tmdb", _) => ExternalId::with_kind(source, "series", value),
                _ => ExternalId::new(source, value),
            };
            for facet in facets {
                if let Some(title) = titles
                    .find_by_external_id_in_facet(facet.clone(), &id)
                    .await?
                {
                    return Ok(Some(title));
                }
            }
        }
        Ok(None)
    }

    /// fork (P83): import Seerr's approved requests as approved Scryer
    /// requests on the titles the library already holds. Run after the
    /// import scan; safe to run again (titles with a request are skipped).
    pub async fn import_seerr_requests(
        &self,
        actor: &User,
        base_url: &str,
        api_key: &str,
    ) -> AppResult<SeerrRequestImportReport> {
        self.require_app_permission(actor, AppPermission::ManageSystemSettings)
            .await?;
        let mut requests = fetch_seerr_requests(base_url, api_key).await?;
        requests.retain(|request| APPROVED_STATUSES.contains(&request.status));
        // Oldest first, so the first request for a title gives its submitter
        // and dates; Seerr lists newest first.
        requests.sort_by_key(|request| (request.created_at, request.id));
        let index = self.seerr_requester_index().await?;
        let mut report = SeerrRequestImportReport::default();

        let mut groups: Vec<(Title, Vec<(String, &SeerrRequest)>)> = Vec::new();
        for request in &requests {
            let Some(title) = self.seerr_request_title(request).await? else {
                report.unmatched_title += 1;
                continue;
            };
            let requester = request
                .requested_by
                .as_ref()
                .and_then(|user| index.find(user));
            let requester = requester.unwrap_or_else(|| {
                report.requester_fallback += 1;
                actor.id.clone()
            });
            match groups.iter_mut().find(|(known, _)| known.id == title.id) {
                Some((_, members)) => members.push((requester, request)),
                None => groups.push((title, vec![(requester, request)])),
            }
        }

        for (title, members) in groups {
            let (submitter, first) = &members[0];
            let mut requesters: Vec<(String, DateTime<Utc>)> = Vec::new();
            for (user_id, request) in &members {
                if !requesters.iter().any(|(known, _)| known == user_id) {
                    requesters.push((user_id.clone(), request.created_at));
                }
            }
            let external_ids = crate::media_requests::normalize_media_request_external_ids(
                title.external_ids.clone(),
            )?;
            let imported = ImportedMediaRequest {
                request: NewMediaRequest {
                    id: Id::new().0,
                    library_id: title.library_id.clone(),
                    facet: title.facet.clone(),
                    identity_fingerprint: crate::media_requests::media_request_identity_fingerprint(
                        &external_ids,
                    ),
                    title: title.name.clone(),
                    sort_title: title.sort_title.clone(),
                    slug: title.slug.clone(),
                    poster_url: title.poster_url.clone(),
                    background_url: title.background_url.clone(),
                    year: title.year,
                    overview: title.overview.clone(),
                    runtime_minutes: title.runtime_minutes,
                    language: title.language.clone(),
                    content_status: title.content_status.clone(),
                    rating_summary: Default::default(),
                    requested_quality_profile_id: None,
                    requested_quality_profile_name: None,
                    requested_monitor_type: None,
                    requested_monitor_selection: None,
                    requested_lease_days: None,
                    metadata_snapshot_json: "{}".to_string(),
                    external_ids,
                    created_by_user_id: submitter.clone(),
                    origin: MediaRequestOrigin::Manual,
                },
                title_id: title.id.clone(),
                created_at: first.created_at,
                resolved_at: first.updated_at.max(first.created_at),
                requesters,
            };
            if self
                .services
                .catalog
                .media_requests
                .import_completed_request(imported)
                .await?
            {
                report.imported += 1;
            } else {
                report.skipped_existing += 1;
            }
        }
        Ok(report)
    }
}
