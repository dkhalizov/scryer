//! Direct metadata adapter (fork, P74): a `MetadataGateway` over TMDB v3,
//! TheTVDB v4 and TVmaze, selected by `SCRYER_METADATA_PROVIDER=direct`.
//!
//! Titles get stateless synthetic SMG ids ([`DirectId`]), so the app's
//! SMG-id-keyed flows work unchanged. Outage rule: every provider failure makes
//! the whole call `Err`; only a provider 404 means "missing".

// ponytail: T1 lays the provider boundary before its callers land (T2-T9);
// drop this allow once every task has landed.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use scryer_application::lists::gateway::{ListChartCatalogEntry, ListChartItem, ListMovieTarget};
use scryer_application::{
    AppError, AppResult, BulkMetadataResult, DiscoveryContextSnapshotSubmitInput,
    DiscoveryContextSnapshotSubmitResult, DiscoveryDashboardResult, DiscoveryPublicFeedInput,
    DiscoveryRelatedResult, MetadataGateway, MetadataSearchItem, MetadataSearchQuery,
    MovieMetadata, MovieTitleBulkResult, MovieTitleRef, MultiMetadataSearchResult,
    RichMetadataSearchItem, SeriesTitleBulkResult, SeriesTitleRef, TitleExternalRef,
    TitleRecommendationsInput, TitleResolution,
};
use scryer_domain::ExternalId;
use scryer_outbound_http::HostRpsProfile;

mod config;
mod http;
mod ids;
mod lang;
mod matching;
mod release_dates;
mod search;
mod series;
mod tmdb;
mod tmdb_tv;
mod tvdb;
mod tvmaze;

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod live_tests;

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;

pub use config::{
    DirectConfig, MetadataProvider, SERIES_SOURCE_PIN_FILE, SeriesSource, pin_series_source,
};
pub use ids::DirectId;

use http::{Fetched, ProviderHttp};

pub struct DirectMetadataGateway {
    config: DirectConfig,
    tmdb: ProviderHttp,
    tvdb: ProviderHttp,
    tvmaze: ProviderHttp,
    tvdb_session: tvdb::TvdbSession,
}

impl DirectMetadataGateway {
    pub fn new(config: DirectConfig) -> Self {
        let rps = |requests_per_second: f64, burst: u32| {
            if config.throttled {
                HostRpsProfile::limited(requests_per_second, burst)
            } else {
                HostRpsProfile::unthrottled()
            }
        };
        let provider = |name: &'static str, profile: HostRpsProfile| {
            ProviderHttp::new(name, profile, config.timeout, config.max_retries)
        };
        let tmdb = provider("tmdb", rps(20.0, 20));
        let tvdb = provider("tvdb", rps(10.0, 10));
        let tvmaze = provider("tvmaze", rps(1.5, 2));
        tracing::info!(
            "metadata provider direct, series source {}",
            config.series_source.as_str()
        );
        Self {
            config,
            tmdb,
            tvdb,
            tvmaze,
            tvdb_session: tvdb::TvdbSession::default(),
        }
    }

    async fn fetch_movie(
        &self,
        id: DirectId,
        language: &str,
        market: &str,
    ) -> AppResult<Fetched<MovieMetadata>> {
        let DirectId::TmdbMovie(tmdb_id) = id else {
            return Err(AppError::Repository(format!(
                "direct metadata: {id:?} is not a movie id"
            )));
        };
        Ok(
            match self.fetch_tmdb_movie(tmdb_id, language, market).await? {
                Fetched::Found(mut movie) => {
                    ids::stamp_identity(id, &mut movie.smg_id, &mut movie.external_ids);
                    movie.primary_source =
                        ids::primary_source(id, self.config.series_source).to_string();
                    Fetched::Found(movie)
                }
                Fetched::NotFound => Fetched::NotFound,
            },
        )
    }

    fn resolution(
        &self,
        ref_index: usize,
        kind: &str,
        has_supported_id: bool,
        target: Option<Target>,
    ) -> TitleResolution {
        let Some(target) = target else {
            let reason = if has_supported_id {
                "not_found"
            } else {
                "no_supported_id"
            };
            return TitleResolution {
                ref_index,
                resolved: false,
                smg_id: None,
                kind: kind.to_string(),
                primary_source: String::new(),
                redirected_from: None,
                created: false,
                external_ids: vec![],
                reason: reason.to_string(),
            };
        };
        let smg_id = target.id.encode();
        let (source, provider_kind) = match target.id {
            DirectId::TmdbMovie(_) => ("tmdb", "movie"),
            DirectId::TvdbSeries(_) => ("tvdb", "series"),
            DirectId::TmdbSeries(_) => ("tmdb", "series"),
        };
        TitleResolution {
            ref_index,
            resolved: true,
            smg_id: Some(smg_id),
            kind: kind.to_string(),
            primary_source: ids::primary_source(target.id, self.config.series_source).to_string(),
            redirected_from: target.redirected_from.filter(|from| *from != smg_id),
            created: false,
            external_ids: vec![
                ExternalId::with_kind("smg", "title", smg_id.to_string()),
                ExternalId::with_kind(source, provider_kind, target.id.provider_id().to_string()),
            ],
            reason: "resolved".to_string(),
        }
    }
}

pub(crate) type BoxFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub id: DirectId,
    pub redirected_from: Option<i64>,
    /// Came from our own stored smg id.
    pub pinned: bool,
}

#[derive(Debug)]
pub(crate) struct BatchOutcome<T> {
    pub by_ref_index: HashMap<usize, T>,
    pub redirects: Vec<(i64, i64)>,
    pub missing_ref_indexes: Vec<usize>,
}

/// resolve(index, ignore_smg) -> target; fetch(id) -> payload. Rules: any Err -> Err; each distinct id fetched once;
/// NotFound for a pinned target -> resolve(index, true) once, fetch that, redirect (old, new) on success, else missing;
/// unresolvable -> missing; redirected_from Some(x) with x != id.encode() -> redirect (x, id.encode()) (deduped).
/// Sequential on purpose. ponytail: one request in flight; add a bounded fan-out when bulk hydration is measurably slow.
/// Boxed-future closures, not `impl AsyncFn`: `AsyncFn` futures are not provably `Send` under `#[async_trait]`.
pub(crate) async fn run_batch<'a, T: Clone>(
    len: usize,
    resolve: impl Fn(usize, bool) -> BoxFuture<'a, AppResult<Option<Target>>>,
    fetch: impl Fn(DirectId) -> BoxFuture<'a, AppResult<Fetched<T>>>,
) -> AppResult<BatchOutcome<T>> {
    let mut targets = Vec::with_capacity(len);
    for index in 0..len {
        targets.push(resolve(index, false).await?);
    }
    // `None` value: the provider answered 404.
    let mut fetched: HashMap<DirectId, Option<T>> = HashMap::new();
    let first_ids = targets
        .iter()
        .flatten()
        .map(|target| target.id)
        .collect::<Vec<_>>();
    fetch_new(&fetch, &first_ids, &mut fetched).await?;

    // Our own stored id that 404s may have moved: resolve again from the provider ids.
    let mut retried_ids = Vec::new();
    for (index, slot) in targets.iter_mut().enumerate() {
        let Some(pinned) = *slot else { continue };
        if !pinned.pinned || !matches!(fetched.get(&pinned.id), Some(None)) {
            continue;
        }
        *slot = resolve(index, true).await?.map(|retry| Target {
            id: retry.id,
            redirected_from: Some(pinned.id.encode()),
            pinned: false,
        });
        retried_ids.extend(slot.map(|target| target.id));
    }
    fetch_new(&fetch, &retried_ids, &mut fetched).await?;

    let mut outcome = BatchOutcome {
        by_ref_index: HashMap::new(),
        redirects: Vec::new(),
        missing_ref_indexes: Vec::new(),
    };
    for (index, target) in targets.into_iter().enumerate() {
        let found = target.and_then(|target| {
            fetched
                .get(&target.id)
                .and_then(Option::as_ref)
                .map(|value| (target, value))
        });
        let Some((target, value)) = found else {
            outcome.missing_ref_indexes.push(index);
            continue;
        };
        let to = target.id.encode();
        if let Some(from) = target.redirected_from
            && from != to
            && !outcome.redirects.contains(&(from, to))
        {
            outcome.redirects.push((from, to));
        }
        outcome.by_ref_index.insert(index, value.clone());
    }
    Ok(outcome)
}

/// Fetches every id not fetched yet, in order. The only place `run_batch` calls `fetch`.
async fn fetch_new<'a, T>(
    fetch: &impl Fn(DirectId) -> BoxFuture<'a, AppResult<Fetched<T>>>,
    ids: &[DirectId],
    fetched: &mut HashMap<DirectId, Option<T>>,
) -> AppResult<()> {
    for &id in ids {
        if fetched.contains_key(&id) {
            continue;
        }
        let value = match fetch(id).await? {
            Fetched::Found(value) => Some(value),
            Fetched::NotFound => None,
        };
        fetched.insert(id, value);
    }
    Ok(())
}

fn positive_id(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok().filter(|id| *id > 0)
}

/// Values of `source` ids whose kind is absent or equals `kind`.
fn external_values<'a>(
    reference: &'a TitleExternalRef,
    source: &'a str,
    kind: &'a str,
) -> impl Iterator<Item = &'a str> + 'a {
    reference
        .external_ids
        .iter()
        .filter(move |id| {
            id.source.trim().eq_ignore_ascii_case(source)
                && id.normalized_kind().is_none_or(|id_kind| id_kind == kind)
        })
        .map(|id| id.value.trim())
        .filter(|value| !value.is_empty())
}

/// `(smg, tvdb, tmdb, imdb)` from a list ref, for one kind.
fn external_ref_ids(
    reference: &TitleExternalRef,
    kind: &str,
) -> (Option<i64>, Option<i64>, Option<i64>, Option<String>) {
    (
        reference.smg_id.filter(|id| *id > 0),
        external_values(reference, "tvdb", kind).find_map(positive_id),
        external_values(reference, "tmdb", kind).find_map(positive_id),
        external_values(reference, "imdb", kind)
            .next()
            .map(str::to_string),
    )
}

/// `(tvdb, tmdb, imdb)` from a search query; `None` when it carries no id.
fn query_ids(query: &MetadataSearchQuery) -> Option<(Option<i64>, Option<i64>, Option<String>)> {
    let tvdb_id = query.tvdb_id.as_deref().and_then(positive_id);
    let tmdb_id = query.tmdb_id.as_deref().and_then(positive_id);
    let imdb_id = query
        .imdb_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    (tvdb_id.is_some() || tmdb_id.is_some() || imdb_id.is_some())
        .then_some((tvdb_id, tmdb_id, imdb_id))
}

/// Our own smg id, or any provider id the adapter can resolve.
fn has_supported_id(
    smg_id: Option<i64>,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    imdb_id: Option<&str>,
) -> bool {
    smg_id.and_then(DirectId::decode).is_some()
        || tvdb_id.is_some()
        || tmdb_id.is_some()
        || imdb_id.is_some_and(|value| !value.trim().is_empty())
}

/// Carries `r.smg_id`; tmdb/imdb/tvdb ids with kind None or "movie"; non-positive dropped.
pub(crate) fn movie_ref_from_external(r: &TitleExternalRef) -> MovieTitleRef {
    let (smg_id, tvdb_id, tmdb_id, imdb_id) = external_ref_ids(r, "movie");
    MovieTitleRef {
        smg_id,
        tvdb_id,
        tmdb_id,
        imdb_id,
    }
}

/// Carries `r.smg_id`; kind None or "series"; non-positive dropped.
pub(crate) fn series_ref_from_external(r: &TitleExternalRef) -> SeriesTitleRef {
    let (smg_id, tvdb_id, tmdb_id, imdb_id) = external_ref_ids(r, "series");
    SeriesTitleRef {
        smg_id,
        tvdb_id,
        tmdb_id,
        imdb_id,
    }
}

/// `None` when the query carries no id.
pub(crate) fn movie_ref_from_query(q: &MetadataSearchQuery) -> Option<MovieTitleRef> {
    query_ids(q).map(|(tvdb_id, tmdb_id, imdb_id)| MovieTitleRef {
        smg_id: None,
        tvdb_id,
        tmdb_id,
        imdb_id,
    })
}

pub(crate) fn series_ref_from_query(q: &MetadataSearchQuery) -> Option<SeriesTitleRef> {
    query_ids(q).map(|(tvdb_id, tmdb_id, imdb_id)| SeriesTitleRef {
        smg_id: None,
        tvdb_id,
        tmdb_id,
        imdb_id,
    })
}

/// Every query gets a key, empty when the provider answered nothing for it.
pub(crate) fn fill_missing_keys(
    queries: &[MetadataSearchQuery],
    mut answer: HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>,
) -> HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>> {
    for query in queries {
        answer.entry(query.clone()).or_default();
    }
    answer
}

/// `"movie"` -> false; `"series"` and `"anime"` (treated as series) -> true.
fn is_series_kind(kind: &str) -> AppResult<bool> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "movie" => Ok(false),
        "series" | "anime" => Ok(true),
        other => Err(AppError::Validation(format!(
            "direct metadata: unknown title kind `{other}`"
        ))),
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[async_trait]
impl MetadataGateway for DirectMetadataGateway {
    fn has_canonical_tag_vocabulary(&self) -> bool {
        false
    }

    async fn search_tvdb(
        &self,
        query: &str,
        type_hint: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<MetadataSearchItem>> {
        let query = MetadataSearchQuery {
            query: query.to_string(),
            type_hint: type_hint.to_string(),
            year,
            imdb_id: None,
            tmdb_id: None,
            tvdb_id: None,
        };
        let mut answer = self
            .search_titles_batch(std::slice::from_ref(&query), type_hint, "eng", false)
            .await?;
        Ok(answer.remove(&query).unwrap_or_default())
    }

    /// Queries carry their own kind, so they are split into a movie and a series batch.
    async fn search_tvdb_batch(
        &self,
        queries: &[MetadataSearchQuery],
        language: &str,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        let (movies, series): (Vec<_>, Vec<_>) = queries
            .iter()
            .cloned()
            .partition(|query| query.type_hint.trim().eq_ignore_ascii_case("movie"));
        let mut answer = HashMap::new();
        if !movies.is_empty() {
            answer.extend(
                self.search_titles_batch(&movies, "movie", language, false)
                    .await?,
            );
        }
        if !series.is_empty() {
            answer.extend(
                self.search_titles_batch(&series, "series", language, false)
                    .await?,
            );
        }
        Ok(answer)
    }

    async fn search_tvdb_rich(
        &self,
        query: &str,
        type_hint: &str,
        limit: i32,
        language: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        self.search_titles(query, type_hint, limit, language, year)
            .await
    }

    async fn search_tvdb_multi(
        &self,
        query: &str,
        limit: i32,
        language: &str,
    ) -> AppResult<MultiMetadataSearchResult> {
        self.search_titles_multi(query, limit, language).await
    }

    async fn search_titles_multi(
        &self,
        query: &str,
        limit: i32,
        language: &str,
    ) -> AppResult<MultiMetadataSearchResult> {
        let limit = limit.clamp(1, 50) as usize;
        let (movies, series) = tokio::join!(
            self.search_movies_rich(query, limit, language, None),
            self.search_series_rich(query, limit, language, None),
        );
        Ok(MultiMetadataSearchResult {
            movies: movies?,
            series: series?,
            anime: vec![],
        })
    }

    async fn get_movie(&self, tvdb_id: i64, language: &str) -> AppResult<MovieMetadata> {
        let reference = MovieTitleRef {
            tvdb_id: Some(tvdb_id),
            ..Default::default()
        };
        self.get_movie_titles(std::slice::from_ref(&reference), language)
            .await?
            .by_ref_index
            .remove(&0)
            .ok_or_else(|| {
                AppError::NotFound(format!("direct metadata: no movie for tvdb id {tvdb_id}"))
            })
    }

    async fn get_metadata_bulk(
        &self,
        movie_tvdb_ids: &[i64],
        series_tvdb_ids: &[i64],
        language: &str,
    ) -> AppResult<BulkMetadataResult> {
        let mut result = BulkMetadataResult::default();
        if !movie_tvdb_ids.is_empty() {
            let refs = movie_tvdb_ids
                .iter()
                .map(|id| MovieTitleRef {
                    tvdb_id: Some(*id),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            let movies = self.get_movie_titles(&refs, language).await?;
            for (index, movie) in movies.by_ref_index {
                result.movies.insert(movie_tvdb_ids[index], movie);
            }
        }
        if !series_tvdb_ids.is_empty() {
            let refs = series_tvdb_ids
                .iter()
                .map(|id| SeriesTitleRef {
                    tvdb_id: Some(*id),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            let series = self.get_series_titles(&refs, language, true, false).await?;
            for (index, show) in series.by_ref_index {
                result.series.insert(series_tvdb_ids[index], show);
            }
        }
        Ok(result)
    }

    async fn get_movie_titles(
        &self,
        refs: &[MovieTitleRef],
        language: &str,
    ) -> AppResult<MovieTitleBulkResult> {
        self.get_movie_titles_for_release_market(refs, language, "US")
            .await
    }

    async fn get_movie_titles_for_release_market(
        &self,
        refs: &[MovieTitleRef],
        language: &str,
        release_market: &str,
    ) -> AppResult<MovieTitleBulkResult> {
        if refs.is_empty() {
            return Ok(MovieTitleBulkResult::default());
        }
        let outcome = run_batch(
            refs.len(),
            |index, ignore_smg| {
                Box::pin(async move {
                    let mut reference = refs[index].clone();
                    if ignore_smg {
                        reference.smg_id = None;
                    }
                    self.resolve_movie_ref(&reference).await
                })
            },
            |id| Box::pin(self.fetch_movie(id, language, release_market)),
        )
        .await?;
        Ok(MovieTitleBulkResult {
            by_ref_index: outcome.by_ref_index,
            redirects: outcome.redirects,
            missing_ref_indexes: outcome.missing_ref_indexes,
        })
    }

    async fn get_series_titles(
        &self,
        refs: &[SeriesTitleRef],
        language: &str,
        include_episodes: bool,
        include_episode_orders: bool,
    ) -> AppResult<SeriesTitleBulkResult> {
        if refs.is_empty() {
            return Ok(SeriesTitleBulkResult::default());
        }
        let outcome = run_batch(
            refs.len(),
            |index, ignore_smg| {
                Box::pin(async move {
                    let mut reference = refs[index].clone();
                    if ignore_smg {
                        reference.smg_id = None;
                    }
                    self.resolve_series_ref(&reference).await
                })
            },
            |id| {
                Box::pin(self.fetch_series(id, language, include_episodes, include_episode_orders))
            },
        )
        .await?;
        Ok(SeriesTitleBulkResult {
            by_ref_index: outcome.by_ref_index,
            redirects: outcome.redirects,
            missing_ref_indexes: outcome.missing_ref_indexes,
        })
    }

    async fn resolve_movie_titles(
        &self,
        refs: &[MovieTitleRef],
        _create_missing: bool,
    ) -> AppResult<Vec<TitleResolution>> {
        let mut resolutions = Vec::with_capacity(refs.len());
        for (index, reference) in refs.iter().enumerate() {
            let supported = has_supported_id(
                reference.smg_id,
                reference.tvdb_id,
                reference.tmdb_id,
                reference.imdb_id.as_deref(),
            );
            let target = if supported {
                self.resolve_movie_ref(reference).await?
            } else {
                None
            };
            resolutions.push(self.resolution(index, "movie", supported, target));
        }
        Ok(resolutions)
    }

    async fn resolve_titles(
        &self,
        refs: &[TitleExternalRef],
        kind: &str,
        _create_missing: bool,
    ) -> AppResult<Vec<TitleResolution>> {
        let series = is_series_kind(kind)?;
        let mut resolutions = Vec::with_capacity(refs.len());
        for (index, reference) in refs.iter().enumerate() {
            let resolution = if series {
                let reference = series_ref_from_external(reference);
                let supported = has_supported_id(
                    reference.smg_id,
                    reference.tvdb_id,
                    reference.tmdb_id,
                    reference.imdb_id.as_deref(),
                );
                let target = if supported {
                    self.resolve_series_ref(&reference).await?
                } else {
                    None
                };
                self.resolution(index, "series", supported, target)
            } else {
                let reference = movie_ref_from_external(reference);
                let supported = has_supported_id(
                    reference.smg_id,
                    reference.tvdb_id,
                    reference.tmdb_id,
                    reference.imdb_id.as_deref(),
                );
                let target = if supported {
                    self.resolve_movie_ref(&reference).await?
                } else {
                    None
                };
                self.resolution(index, "movie", supported, target)
            };
            resolutions.push(resolution);
        }
        Ok(resolutions)
    }

    /// One row per distinct id, in input order. Direct titles have no parents.
    async fn list_movie_targets(&self, ids: &[i64]) -> AppResult<Vec<ListMovieTarget>> {
        let mut seen = HashSet::new();
        Ok(ids
            .iter()
            .copied()
            .filter(|id| seen.insert(*id))
            .map(|movie_id| ListMovieTarget {
                movie_id,
                parents: vec![],
            })
            .collect())
    }

    async fn list_chart_catalog(&self, language: &str) -> AppResult<Vec<ListChartCatalogEntry>> {
        let _ = language;
        Ok(vec![])
    }

    /// Never an empty `Ok`: an empty chart makes every followed item leave.
    async fn list_chart_items(
        &self,
        provider: &str,
        chart_key: &str,
        scope: &str,
        limit: i32,
        language: &str,
    ) -> AppResult<Vec<ListChartItem>> {
        let _ = (provider, chart_key, scope, limit, language);
        Err(AppError::Repository(
            "direct metadata: charts are not available".into(),
        ))
    }

    async fn search_titles(
        &self,
        query: &str,
        kind: &str,
        limit: i32,
        language: &str,
        year: Option<i32>,
    ) -> AppResult<Vec<RichMetadataSearchItem>> {
        let limit = limit.clamp(1, 50) as usize;
        if is_series_kind(kind)? {
            self.search_series_rich(query, limit, language, year).await
        } else {
            self.search_movies_rich(query, limit, language, year).await
        }
    }

    async fn search_titles_batch(
        &self,
        queries: &[MetadataSearchQuery],
        kind: &str,
        language: &str,
        _create_missing: bool,
    ) -> AppResult<HashMap<MetadataSearchQuery, Vec<MetadataSearchItem>>> {
        let answer = if is_series_kind(kind)? {
            self.search_series_batch(queries, language).await?
        } else {
            self.search_movies_batch(queries, language).await?
        };
        Ok(fill_missing_keys(queries, answer))
    }

    async fn title_recommendations(
        &self,
        input: &TitleRecommendationsInput,
    ) -> AppResult<DiscoveryRelatedResult> {
        let _ = input;
        Ok(DiscoveryRelatedResult {
            results: vec![],
            groups: vec![],
            generated_at: now_rfc3339(),
            ..Default::default()
        })
    }

    async fn discover_public_feed(
        &self,
        input: &DiscoveryPublicFeedInput,
    ) -> AppResult<DiscoveryDashboardResult> {
        let _ = input;
        Ok(DiscoveryDashboardResult {
            sections: vec![],
            generated_at: now_rfc3339(),
            ..Default::default()
        })
    }

    async fn submit_discovery_context_snapshot(
        &self,
        input: &DiscoveryContextSnapshotSubmitInput,
    ) -> AppResult<DiscoveryContextSnapshotSubmitResult> {
        let _ = input;
        Ok(DiscoveryContextSnapshotSubmitResult {
            request_id: None,
            status: "unsupported".to_string(),
            retry_after_seconds: 86400,
            ..Default::default()
        })
    }
}
