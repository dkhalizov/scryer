//! fork (P54): test seam for the request lifecycle cases (`parity_support::requests`).
//! An app on the unit tests' media-request fixtures: an in-memory request
//! store that follows the SQL store's contract (one row per submission, no
//! uniqueness on the subject, status-guarded resolves), the default movie and
//! series libraries with the 1080p and 4k request profiles allowed, and the
//! list engine's in-memory fakes for the watchlist gate. Built only with the
//! `parity-support` feature or under cfg(test).

use super::*;

use scryer_domain::{
    ListMode, ListPolicy, ListScope, ListSubscription, MediaRequest, MediaRequestOrigin,
    MediaRequestStatus, MonitorSelection, UserListPolicy,
};

pub use super::support_bootstrap_fixtures::LibrarySeason;

pub struct Fixture {
    pub app: AppUseCase,
    harness: MediaRequestTestHarness,
}

/// A fresh app whose default movie and series libraries allow the "1080p" and
/// "4k" request profiles.
pub async fn fixture() -> Fixture {
    let harness = bootstrap_media_request_app();
    for facet in [MediaFacet::Movie, MediaFacet::Series] {
        let library_id = scryer_domain::default_library_id_for_facet(&facet);
        harness
            .app
            .update_library_settings(
                &harness.user,
                &library_id,
                LibrarySettingsOverrideDraft {
                    request_quality_profile_ids: Some(vec!["1080p".to_string(), "4k".to_string()]),
                    ..empty_library_settings_override()
                },
            )
            .await
            .expect("request profile allowlist should save");
    }
    Fixture {
        app: harness.app.clone(),
        harness,
    }
}

impl Fixture {
    /// A request for subject number `n` in the default library of `facet`.
    /// With `seasons` the request picks those seasons (`advanced` monitoring).
    pub fn input(
        &self,
        facet: MediaFacet,
        n: i64,
        seasons: Option<Vec<i32>>,
    ) -> SubmitMediaRequestInput {
        let library_id = scryer_domain::default_library_id_for_facet(&facet);
        let mut input = media_request_input(library_id, 9000 + n);
        input.facet = facet;
        if let Some(seasons) = seasons {
            input.requested_monitor_type = Some("advanced".to_string());
            input.requested_monitor_selection = Some(MonitorSelection {
                seasons,
                series_movies: vec![],
            });
        }
        input
    }

    /// Files a request as `requester` through the production submit path and
    /// returns its id. The requester must hold Request and not auto-approve,
    /// or the request will not stay pending.
    pub async fn submit(
        &self,
        requester: &User,
        facet: MediaFacet,
        n: i64,
        seasons: Option<Vec<i32>>,
    ) -> String {
        self.app
            .submit_media_request(requester, self.input(facet, n, seasons))
            .await
            .expect("seed request")
            .request_id
    }

    /// Puts a stored request into `status` without going through approval
    /// (no title is created).
    pub async fn force_status(&self, request_id: &str, status: MediaRequestStatus) {
        let mut requests = self.harness.media_requests.requests.lock().await;
        let request = requests
            .iter_mut()
            .find(|request| request.id == request_id)
            .expect("request to force");
        request.status = status;
    }

    /// Moves a stored request's timestamps into the past, so a later change
    /// shows as an advance of `updated_at`.
    pub async fn age(&self, request_id: &str) {
        let mut requests = self.harness.media_requests.requests.lock().await;
        let request = requests
            .iter_mut()
            .find(|request| request.id == request_id)
            .expect("request to age");
        let past = chrono::Utc::now() - chrono::Duration::minutes(10);
        request.created_at = past;
        request.updated_at = past;
    }

    /// fork (P69): the library already holds series `n` with these seasons
    /// (one collection and one episode each). Later calls on `app` read the
    /// seasons' files.
    pub async fn add_library_series(&mut self, n: i64, seasons: &[(i32, LibrarySeason)]) {
        self.app = self.harness.add_library_series(9000 + n, seasons).await;
    }

    /// Every stored request, in submission order.
    pub async fn requests(&self) -> Vec<MediaRequest> {
        self.harness.media_requests.requests.lock().await.clone()
    }

    /// One stored request.
    pub async fn request(&self, request_id: &str) -> Option<MediaRequest> {
        self.requests()
            .await
            .into_iter()
            .find(|request| request.id == request_id)
    }

    /// The user whose list the watchlist cases run for: holds Request on every
    /// library, as the fixture's own requester does.
    pub fn list_owner(&self) -> User {
        self.harness.user.clone()
    }

    /// A personal Request-mode list of `owner` files the watchlist item for
    /// subject `n` (a series) through the list engine's request action, the
    /// way a sync does for a member on the default policy (held for review).
    pub async fn list_request(&self, facet: MediaFacet, n: i64) -> Result<MediaRequest, AppError> {
        use crate::lists::AppListActions;
        use crate::lists::act::ListActions;
        use crate::lists::test_support::{resolved_item, route, subscription};

        let owner = self.list_owner();
        self.harness.users.store.lock().await.push(owner.clone());
        let list = ListSubscription {
            scope: ListScope::Personal,
            mode: ListMode::Request,
            owner_user_id: owner.id.clone(),
            ..subscription("watchlist")
        };
        let library_id = scryer_domain::default_library_id_for_facet(&facet);
        let mut route = route(facet.clone(), &library_id);
        // A list route's monitor type starts empty (lists/personal.rs).
        route.monitor_type = String::new();
        let mut item = resolved_item("watchlist-item");
        item.kind = Some(facet);
        item.external_ids = vec![ExternalId::new("tvdb".to_string(), (9000 + n).to_string())];
        let request_id = AppListActions::new(&self.app)
            .submit_request(&list, &route, &item, true)
            .await?;
        Ok(self
            .request(&request_id)
            .await
            .expect("the filed request is stored"))
    }
}

/// One sync pass over a personal Request list of one member whose watchlist
/// holds `keys`, with the list engine's recording actions. `policy` is the
/// member's stored list policy (`None`: no row, the default). Returns the item
/// keys the sync filed a request for, with whether each was held for review.
pub async fn watchlist_sync(policy: Option<ListPolicy>, keys: &[&str]) -> Vec<(String, bool)> {
    use crate::lists::ListProviderConfigs;
    use crate::lists::sync::{ListSyncContext, sync_due_subscriptions};
    use crate::lists::test_support::{
        FixtureResolver, MemoryListStore, PROVIDER, RecordedAction, RecordingActions,
        ScriptedCharts, ScriptedLists, ScriptedProvider, at, subscription,
    };

    let list = ListSubscription {
        scope: ListScope::Personal,
        mode: ListMode::Request,
        credential_id: Some("account-one".to_string()),
        ..subscription("list-a")
    };
    let store = MemoryListStore::with_subscriptions(vec![list]);
    store
        .accounts
        .lock()
        .unwrap()
        .push(scryer_domain::UserListAccount {
            id: "account-one".to_string(),
            user_id: "owner-one".to_string(),
            provider: PROVIDER.to_string(),
            external_user_id: "external-one".to_string(),
            username: "fixture-member".to_string(),
            display_name: None,
            credential: scryer_domain::ListAccountCredential {
                access_token: "fixture-token".to_string(),
                ..scryer_domain::ListAccountCredential::default()
            },
            status: scryer_domain::UserListAccountStatus::Active,
            error_message: None,
            linked_at: at(0),
            last_used_at: None,
            last_refresh_at: None,
            updated_at: at(0),
        });
    if let Some(policy) = policy {
        store.policies.lock().unwrap().push(UserListPolicy {
            user_id: "owner-one".to_string(),
            policy,
            updated_by_user_id: None,
            updated_at: at(0),
        });
    }
    let lists = ScriptedLists::new();
    lists.serve("list-a", keys);
    let provider = ScriptedProvider(lists);
    let charts = ScriptedCharts::default();
    let resolver = FixtureResolver::default();
    let actions = RecordingActions::default();
    let provider_configs = ListProviderConfigs::default();
    let context = ListSyncContext {
        subscriptions: &store,
        memberships: &store,
        exclusions: &store,
        accounts: &store,
        policies: &store,
        plugins: &provider,
        charts: &charts,
        resolver: &resolver,
        actions: &actions,
        provider_configs: &provider_configs,
    };
    sync_due_subscriptions(&context, at(0), Some("job-run-one".to_string()))
        .await
        .expect("sync pass");
    actions
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            RecordedAction::Request { item_key, hold } => Some((item_key, hold)),
            _ => None,
        })
        .collect()
}

/// Whether `origin` is a personal list's.
pub fn is_personal_list_origin(origin: &MediaRequestOrigin) -> bool {
    matches!(origin, MediaRequestOrigin::PersonalList { .. })
}
