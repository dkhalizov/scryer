//! A subtitle provider stand-in at the plugin port (the Bazarr leg of the
//! chain). Providers reach Scryer only through `SubtitlePluginProvider`, so
//! there is no wire to fake. Offers are set by the test between cycles.
// fork (P48)

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use scryer_application::subtitles::{SubtitleFile, SubtitleMatch, SubtitleQuery};
use scryer_application::{
    AppError, AppResult, SubtitlePluginProvider, SubtitleProviderClient,
    SubtitleProviderValidationResult,
};
use scryer_domain::{PluginHostBindingId, SubtitleProviderConfig};

pub const FAKE_SUBS: &str = "fakesubs";

/// An offer from the fake provider; the score is raw (movie max 120).
pub fn offer(id: &str, score: i32, hearing_impaired: bool, forced: bool) -> SubtitleMatch {
    SubtitleMatch {
        provider: FAKE_SUBS.into(),
        provider_file_id: id.into(),
        language: "eng".into(),
        release_info: None,
        score,
        score_percent: score * 100 / 120,
        hearing_impaired,
        forced,
        ai_translated: false,
        machine_translated: false,
        uploader: None,
        download_count: None,
        hash_matched: false,
        episode_unverified: false,
        manual_episode_unverified: false,
        provider_config_id: None,
    }
}

/// [`offer`] in another language (P54: a provider that answers outside the asked languages).
pub fn offer_in(language: &str, id: &str, score: i32, hearing_impaired: bool, forced: bool) -> SubtitleMatch {
    SubtitleMatch { language: language.into(), ..offer(id, score, hearing_impaired, forced) }
}

/// Shared state: what the provider offers and what it was asked.
#[derive(Clone, Default)]
pub struct FakeSubs {
    offers: Arc<Mutex<Vec<SubtitleMatch>>>,
    queries: Arc<Mutex<Vec<SubtitleQuery>>>,
    leaky: Arc<std::sync::atomic::AtomicBool>,
}

impl FakeSubs {
    pub fn set_offers(&self, offers: Vec<SubtitleMatch>) {
        *self.offers.lock().unwrap() = offers;
    }

    /// P54: answer with every offer, whatever languages were asked for.
    pub fn set_leaky(&self, leaky: bool) {
        self.leaky.store(leaky, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn queries(&self) -> Vec<SubtitleQuery> {
        self.queries.lock().unwrap().clone()
    }
}

#[async_trait]
impl SubtitleProviderClient for FakeSubs {
    async fn search(&self, query: &SubtitleQuery) -> AppResult<Vec<SubtitleMatch>> {
        self.queries.lock().unwrap().push(query.clone());
        // a real provider answers only for the asked languages
        Ok(self
            .offers
            .lock()
            .unwrap()
            .iter()
            .filter(|o| self.leaky.load(std::sync::atomic::Ordering::SeqCst) || query.languages.contains(&o.language))
            .cloned()
            .collect())
    }

    async fn download(&self, _provider_file_id: &str) -> AppResult<SubtitleFile> {
        Ok(SubtitleFile {
            content: b"1\n00:00:01,000 --> 00:00:02,000\nline\n".to_vec(),
            format: "srt".into(),
            filename: None,
            content_type: None,
        })
    }

    async fn validate_connection(&self) -> AppResult<SubtitleProviderValidationResult> {
        Err(AppError::Repository("not used by the flow checks".into()))
    }

    fn name(&self) -> &str {
        FAKE_SUBS
    }
}

pub struct FakeSubsProvider(pub FakeSubs);

impl SubtitlePluginProvider for FakeSubsProvider {
    fn client_for_config(
        &self,
        config: &SubtitleProviderConfig,
        _host_bindings: &HashMap<PluginHostBindingId, String>,
    ) -> Option<Arc<dyn SubtitleProviderClient>> {
        (config.provider_type == FAKE_SUBS).then(|| Arc::new(self.0.clone()) as _)
    }

    fn available_provider_types(&self) -> Vec<String> {
        vec![FAKE_SUBS.into()]
    }

    fn supports_catalog_search_for_provider(&self, provider_type: &str) -> bool {
        provider_type == FAKE_SUBS
    }

    fn recommended_facets_for_provider(&self, _provider_type: &str) -> Vec<String> {
        vec!["movie".into()]
    }

    fn config_fields_for_provider(&self, _provider_type: &str) -> Vec<scryer_domain::ConfigFieldDef> {
        Vec::new()
    }

    fn plugin_name_for_provider(&self, provider_type: &str) -> Option<String> {
        Some(provider_type.into())
    }
}
