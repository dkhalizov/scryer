//! fork (P54): test seam for the quality-profile delete guard
//! (`delete_quality_profile`). Reached from tests/ as
//! `scryer_application::parity_support::profile_delete`. Built only with the
//! `parity-support` feature or under cfg(test).

use super::*;

/// An app whose profile store holds `profiles`, with `global` as the global
/// default, plus its admin user.
pub struct Fixture {
    pub app: AppUseCase,
    pub user: User,
    profiles: Arc<StoredQualityProfileRepo>,
    lists: Arc<crate::lists::test_support::MemoryListStore>,
}

pub async fn fixture(global: &str, profile_ids: &[&str]) -> Fixture {
    let settings = Arc::new(StoredSettingsRepo::default());
    settings
        .set_value(
            SETTINGS_SCOPE_SYSTEM,
            QUALITY_PROFILE_ID_KEY,
            &format!("\"{global}\""),
        )
        .await;
    let profiles = Arc::new(StoredQualityProfileRepo::default());
    profiles
        .set_profiles(
            profile_ids
                .iter()
                .map(|id| test_quality_profile(id))
                .collect(),
        )
        .await;
    let (app, user) = bootstrap_with_settings_repo_and_profiles(
        settings,
        profiles.clone(),
        Arc::new(MockIndexerClient),
    );
    // fork (P59): a list store, so a list route can hold a profile.
    let lists = Arc::new(crate::lists::test_support::MemoryListStore::default());
    let app = app.with_test_overrides(|builder| builder.with_list_store(lists.clone()));
    Fixture {
        app,
        user,
        profiles,
        lists,
    }
}

impl Fixture {
    /// Adds a title of `facet` that explicitly selects `profile_id` (the
    /// `scryer:quality-profile:` tag).
    pub async fn add_title(&self, facet: MediaFacet, profile_id: &str) {
        self.app
            .add_title(
                &self.user,
                NewTitle {
                    name: "Profile Reference".to_string(),
                    facet,
                    tags: vec![format!("scryer:quality-profile:{profile_id}")],
                    ..Default::default()
                },
            )
            .await
            .expect("add title with an explicit profile");
    }

    /// fork (P59): adds a list whose one `facet` route adds titles with
    /// `profile_id`.
    pub fn add_list_route(&self, facet: MediaFacet, profile_id: &str) {
        let mut subscription = crate::lists::test_support::subscription("profile-list");
        let mut route = crate::lists::test_support::route(facet.clone(), "library-1");
        route.quality_profile_id = Some(profile_id.to_string());
        subscription.kinds = vec![facet];
        subscription.routes = vec![route];
        self.lists.subscriptions.lock().unwrap().push(subscription);
    }

    /// `delete_quality_profile`, the error as text.
    pub async fn delete(&self, profile_id: &str) -> Result<(), String> {
        self.app
            .delete_quality_profile(&self.user, profile_id)
            .await
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    }

    /// Ids of the profiles still stored.
    pub async fn profile_ids(&self) -> Vec<String> {
        self.profiles
            .profiles
            .lock()
            .await
            .iter()
            .map(|p| p.id.clone())
            .collect()
    }
}
