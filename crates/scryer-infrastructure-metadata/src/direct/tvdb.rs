//! TheTVDB v4 series and episodes (owner T4; T5 adds series search).

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use scryer_application::{
    AppError, AppResult, ContentCertification, ContentRating, EpisodeMetadata, SeasonMetadata,
    SeriesMetadata, TitleCredit,
};
use scryer_domain::{EpisodeOrderEntry, EpisodeOrderSet, ExternalId, TaggedAlias};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::DirectMetadataGateway;
use super::http::{Fetched, HttpFailure, Secret};
use super::lang::{merge_tagged_aliases, put_original_title_first};
use crate::metadata::gateway::client::normalize_artwork_url;

/// TVDB tokens last a month; log in again a few days early.
const TOKEN_LIFETIME: Duration = Duration::from_secs(25 * 24 * 60 * 60);
/// 100 pages of 500 episodes; more means the paging never ends.
const MAX_EPISODE_PAGES: u32 = 100;
const MAX_CREDITS: usize = 20;
/// Orders fetched for `include_episode_orders`, when the series lists them.
const EXTRA_ORDERS: [&str; 3] = ["dvd", "alternate", "absolute"];

pub(super) struct TvdbToken {
    token: Secret,
    issued: Instant,
}

pub(super) struct TvdbArtworkTypes {
    series_poster: i64,
    series_background: i64,
}

/// TVDB login token and cached artwork types.
#[derive(Default)]
pub(super) struct TvdbSession {
    token: tokio::sync::Mutex<Option<TvdbToken>>,
    artwork_types: tokio::sync::OnceCell<TvdbArtworkTypes>,
}

pub(super) fn token_is_stale(issued: Instant, now: Instant) -> bool {
    now.saturating_duration_since(issued) >= TOKEN_LIFETIME
}

/// Ids and language codes go into URL paths: ASCII alphanumerics only.
fn path_safe(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn text(value: Option<String>) -> String {
    value
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

fn non_empty(value: Option<String>) -> Option<String> {
    Some(text(value)).filter(|value| !value.is_empty())
}

/// fork (P77): TVDB tells same-named series apart as "Name (2020)"; the year shows on its own,
/// so a trailing "(<own year>)" is dropped. Any other parenthesised suffix ("(UK)") stays.
fn without_own_year(name: String, year: Option<i32>) -> String {
    let stripped = year.and_then(|year| {
        name.trim_end()
            .strip_suffix(&format!("({year})"))
            .map(str::trim_end)
            .filter(|rest| !rest.is_empty())
            .map(str::to_string)
    });
    stripped.unwrap_or(name)
}

// --- Wire shapes (TVDB v4; every field that can be null is an Option) ---

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct LoginData {
    token: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Named {
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ArtworkType {
    id: i64,
    name: Option<String>,
    record_type: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RemoteId {
    id: Option<String>,
    source_name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Alias {
    language: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct NameTranslation {
    name: Option<String>,
    language: Option<String>,
    is_primary: Option<bool>,
    aliases: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OverviewTranslation {
    overview: Option<String>,
    language: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Translations {
    name_translations: Option<Vec<NameTranslation>>,
    overview_translations: Option<Vec<OverviewTranslation>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ContentRatingRow {
    name: Option<String>,
    country: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Character {
    name: Option<String>,
    people_id: Option<i64>,
    person_name: Option<String>,
    #[serde(rename = "personImgURL")]
    person_img_url: Option<String>,
    people_type: Option<String>,
    sort: Option<i32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Artwork {
    image: Option<String>,
    #[serde(rename = "type")]
    kind: Option<i64>,
    language: Option<String>,
    score: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeasonKind {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Season {
    id: i64,
    number: Option<i32>,
    name: Option<String>,
    #[serde(rename = "type")]
    kind: Option<SeasonKind>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SeriesRecord {
    id: i64,
    name: Option<String>,
    slug: Option<String>,
    year: Option<String>,
    first_aired: Option<String>,
    overview: Option<String>,
    status: Option<Named>,
    original_language: Option<String>,
    original_country: Option<String>,
    original_network: Option<Named>,
    latest_network: Option<Named>,
    average_runtime: Option<i32>,
    image: Option<String>,
    is_order_randomized: Option<bool>,
    genres: Option<Vec<Named>>,
    content_ratings: Option<Vec<ContentRatingRow>>,
    characters: Option<Vec<Character>>,
    aliases: Option<Vec<Alias>>,
    translations: Option<Translations>,
    remote_ids: Option<Vec<RemoteId>>,
    artworks: Option<Vec<Artwork>>,
    seasons: Option<Vec<Season>>,
    season_types: Option<Vec<SeasonKind>>,
}

/// fork (P77): `/series/{id}` read for its popularity score alone.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ScoreRecord {
    score: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RemoteIdsRecord {
    remote_ids: Option<Vec<RemoteId>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RemoteIdHit {
    series: Option<RemoteIdSeries>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RemoteIdSeries {
    id: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Episode {
    id: i64,
    name: Option<String>,
    aired: Option<String>,
    runtime: Option<i32>,
    overview: Option<String>,
    image: Option<String>,
    number: Option<i32>,
    absolute_number: Option<i32>,
    season_number: Option<i32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EpisodePageData {
    episodes: Option<Vec<Episode>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Links {
    next: Option<String>,
}

#[derive(Deserialize)]
struct EpisodePage {
    data: EpisodePageData,
    #[serde(default)]
    links: Option<Links>,
}

/// One `/search?type=series` record: ids and years arrive as strings,
/// `translations` and `overviews` as maps of 3-letter language to text.
#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchRecord {
    tvdb_id: Option<String>,
    name: Option<String>,
    aliases: Option<Vec<String>>,
    translations: Option<BTreeMap<String, Option<String>>>,
    overviews: Option<BTreeMap<String, Option<String>>>,
    overview: Option<String>,
    year: Option<String>,
    image_url: Option<String>,
    thumbnail: Option<String>,
    status: Option<String>,
    primary_language: Option<String>,
}

/// A TVDB series search hit (T5).
pub(super) struct TvdbSeriesHit {
    pub tvdb_id: i64,
    pub name: String,
    pub aliases: Vec<String>,
    pub translations: Vec<String>,
    pub year: Option<i32>,
    pub image_url: Option<String>,
    pub overview: String,
    pub status: String,
    pub primary_language: String,
}

/// `None` for a record without a usable TVDB id.
fn series_hit(record: SearchRecord, language: &str) -> Option<TvdbSeriesHit> {
    let tvdb_id = record
        .tvdb_id
        .as_deref()
        .and_then(|id| id.trim().parse::<i64>().ok())
        .filter(|id| *id > 0)?;
    let overview = record
        .overviews
        .unwrap_or_default()
        .remove(language)
        .and_then(non_empty)
        .unwrap_or_else(|| text(record.overview));
    let year = record
        .year
        .and_then(|year| year.trim().parse::<i32>().ok())
        .filter(|year| *year > 0);
    // fork (P77): names lose their own "(year)" suffix (`without_own_year`).
    Some(TvdbSeriesHit {
        tvdb_id,
        name: without_own_year(text(record.name), year),
        aliases: record
            .aliases
            .unwrap_or_default()
            .into_iter()
            .filter_map(|alias| non_empty(Some(alias)))
            .map(|alias| without_own_year(alias, year))
            .collect(),
        translations: record
            .translations
            .unwrap_or_default()
            .into_values()
            .filter_map(non_empty)
            .map(|translation| without_own_year(translation, year))
            .collect(),
        year,
        // fork (P148): a hit's poster is only shown, never stored, so the small one will do.
        image_url: non_empty(record.thumbnail)
            .or_else(|| non_empty(record.image_url))
            .map(|url| normalize_artwork_url(&url)),
        overview,
        status: text(record.status),
        primary_language: text(record.primary_language).to_ascii_lowercase(),
    })
}

/// The remote id whose `sourceName` contains `source` (case-insensitive).
fn remote_id(ids: &[RemoteId], source: &str) -> Option<String> {
    let source = source.to_ascii_lowercase();
    ids.iter()
        .filter(|id| {
            id.source_name
                .as_deref()
                .is_some_and(|name| name.to_ascii_lowercase().contains(&source))
        })
        .find_map(|id| non_empty(id.id.clone()))
}

fn tmdb_remote_id(ids: &[RemoteId]) -> Option<i64> {
    remote_id(ids, "themoviedb")
        .and_then(|id| id.parse::<i64>().ok())
        .filter(|id| *id > 0)
}

/// A date when present and well-formed, past or future; `""` otherwise.
pub(super) fn air_date(aired: Option<String>) -> String {
    let aired = text(aired);
    if chrono::NaiveDate::parse_from_str(&aired, "%Y-%m-%d").is_ok() {
        aired
    } else {
        String::new()
    }
}

fn credit_kind(people_type: Option<&str>) -> Option<&'static str> {
    match people_type?.trim().to_ascii_lowercase().as_str() {
        "actor" | "guest star" => Some("cast"),
        "director" => Some("director"),
        "writer" => Some("writer"),
        _ => None,
    }
}

fn credits(mut characters: Vec<Character>) -> Vec<TitleCredit> {
    characters.sort_by_key(|character| character.sort.unwrap_or(i32::MAX));
    characters
        .into_iter()
        .filter_map(|character| {
            let kind = credit_kind(character.people_type.as_deref())?;
            let person_id = character.people_id.filter(|id| *id > 0)?.to_string();
            Some(TitleCredit {
                kind: kind.to_string(),
                person_id: person_id.clone(),
                person_name: text(character.person_name),
                person_original_name: String::new(),
                person_image_url: normalize_artwork_url(&text(character.person_img_url)),
                person_source: "tvdb".to_string(),
                person_external_id: person_id,
                character_name: if kind == "cast" {
                    text(character.name)
                } else {
                    String::new()
                },
                language: String::new(),
                billing_order: character.sort.unwrap_or_default(),
                episode_count: None,
            })
        })
        .take(MAX_CREDITS)
        .collect()
}

fn content_ratings(rows: Vec<ContentRatingRow>) -> Vec<ContentRating> {
    let mut ratings: Vec<ContentRating> = Vec::new();
    for row in rows {
        let (Some(country), Some(value)) = (non_empty(row.country), non_empty(row.name)) else {
            continue;
        };
        let certification = ContentCertification {
            value,
            source: "tvdb".to_string(),
            release_type: None,
        };
        match ratings.iter_mut().find(|rating| rating.country == country) {
            Some(rating) => rating.certifications.push(certification),
            None => ratings.push(ContentRating {
                country,
                certifications: vec![certification],
                age_rating: None,
                age_rating_source: None,
            }),
        }
    }
    ratings
}

/// Highest score of `kind`, preferring the original language, then English, then any.
fn best_artwork(artworks: &[Artwork], kind: i64, original_language: &str) -> Option<String> {
    let rank = |artwork: &Artwork| match artwork.language.as_deref() {
        Some(language) if language.eq_ignore_ascii_case(original_language) => 2,
        Some(language) if language.eq_ignore_ascii_case("eng") => 1,
        _ => 0,
    };
    artworks
        .iter()
        .filter(|artwork| artwork.kind == Some(kind))
        .filter(|artwork| {
            artwork
                .image
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty())
        })
        .max_by(|left, right| {
            rank(left).cmp(&rank(right)).then(
                left.score
                    .unwrap_or_default()
                    .total_cmp(&right.score.unwrap_or_default()),
            )
        })
        .map(|artwork| normalize_artwork_url(artwork.image.as_deref().unwrap_or_default()))
}

fn tagged_aliases(aliases: &[Alias], translations: &[NameTranslation]) -> Vec<TaggedAlias> {
    let tagged = |name: Option<String>, language: Option<String>| {
        Some(TaggedAlias {
            name: non_empty(name)?,
            language: non_empty(language)?.to_ascii_lowercase(),
            country: None,
        })
    };
    let mut candidates = aliases
        .iter()
        .filter_map(|alias| tagged(alias.name.clone(), alias.language.clone()))
        .collect::<Vec<_>>();
    for translation in translations {
        candidates.extend(tagged(
            translation.name.clone(),
            translation.language.clone(),
        ));
        for alias in translation.aliases.iter().flatten() {
            candidates.extend(tagged(Some(alias.clone()), translation.language.clone()));
        }
    }
    let mut merged = Vec::new();
    merge_tagged_aliases(&mut merged, candidates);
    merged
}

/// Keeps one episode per `(season, number)`, the lowest TVDB id; skips null numbers.
fn episodes_by_number(series_id: i64, episodes: Vec<Episode>) -> BTreeMap<(i32, i32), Episode> {
    let mut by_number: BTreeMap<(i32, i32), Episode> = BTreeMap::new();
    for episode in episodes {
        let (Some(season), Some(number)) = (episode.season_number, episode.number) else {
            tracing::debug!(
                series_id,
                episode_id = episode.id,
                "tvdb episode without a number, skipped"
            );
            continue;
        };
        match by_number.get(&(season, number)) {
            Some(kept) if kept.id <= episode.id => {
                tracing::warn!(
                    series_id,
                    season,
                    number,
                    kept = kept.id,
                    dropped = episode.id,
                    "tvdb duplicate episode number"
                );
            }
            Some(kept) => {
                tracing::warn!(
                    series_id,
                    season,
                    number,
                    kept = episode.id,
                    dropped = kept.id,
                    "tvdb duplicate episode number"
                );
                by_number.insert((season, number), episode);
            }
            None => {
                by_number.insert((season, number), episode);
            }
        }
    }
    by_number
}

impl DirectMetadataGateway {
    fn tvdb_url(&self, path: &str) -> String {
        format!("{}{path}", self.config.tvdb_base)
    }

    /// The current token, logging in when there is none, it is stale, or it is
    /// the one TVDB just refused. The session lock is held across the login, so
    /// concurrent callers wait on one login.
    async fn tvdb_token(&self, refused: Option<&Secret>) -> AppResult<Secret> {
        let Some(api_key) = self.config.tvdb_api_key.as_ref() else {
            return Err(AppError::Repository("direct metadata: no TVDB key".into()));
        };
        let mut slot = self.tvdb_session.token.lock().await;
        if let Some(current) = slot.as_ref()
            && !token_is_stale(current.issued, Instant::now())
            && refused.is_none_or(|refused| refused.expose() != current.token.expose())
        {
            return Ok(Secret::new(current.token.expose()));
        }
        let mut body = serde_json::json!({ "apikey": api_key.expose() });
        if let Some(pin) = self.config.tvdb_pin.as_ref() {
            body["pin"] = serde_json::Value::from(pin.expose());
        }
        let login: Envelope<LoginData> = self
            .tvdb
            .post_json("login", &self.tvdb_url("/login"), &body)
            .await?;
        *slot = Some(TvdbToken {
            token: Secret::new(login.data.token.as_str()),
            issued: Instant::now(),
        });
        Ok(Secret::new(login.data.token))
    }

    /// Every TVDB GET: a 401 logs in again once and retries once; a second 401 is `Err`.
    async fn tvdb_get<T: DeserializeOwned>(
        &self,
        label: &'static str,
        path: &str,
        query: &[(&str, String)],
    ) -> AppResult<Fetched<T>> {
        let url = self.tvdb_url(path);
        let token = self.tvdb_token(None).await?;
        match self.tvdb.get_json(label, &url, query, Some(&token)).await {
            Err(HttpFailure::Unauthorized) => {
                let token = self.tvdb_token(Some(&token)).await?;
                Ok(self.tvdb.get_json(label, &url, query, Some(&token)).await?)
            }
            other => Ok(other?),
        }
    }

    /// Like `tvdb_get`, for resources that must exist: a 404 is `Err`.
    async fn tvdb_get_required<T: DeserializeOwned>(
        &self,
        label: &'static str,
        path: &str,
        query: &[(&str, String)],
    ) -> AppResult<T> {
        match self.tvdb_get(label, path, query).await? {
            Fetched::Found(value) => Ok(value),
            Fetched::NotFound => Err(AppError::Repository(format!(
                "direct metadata: tvdb {label}: 404"
            ))),
        }
    }

    async fn tvdb_artwork_types(&self) -> AppResult<&TvdbArtworkTypes> {
        self.tvdb_session
            .artwork_types
            .get_or_try_init(|| async {
                let types: Envelope<Vec<ArtworkType>> = self
                    .tvdb_get_required("artwork types", "/artwork/types", &[])
                    .await?;
                let id_of = |name: &str| {
                    types
                        .data
                        .iter()
                        .find(|kind| {
                            kind.record_type.as_deref() == Some("series")
                                && kind.name.as_deref() == Some(name)
                        })
                        .map_or(0, |kind| kind.id)
                };
                Ok(TvdbArtworkTypes {
                    series_poster: id_of("Poster"),
                    series_background: id_of("Background"),
                })
            })
            .await
    }

    /// Every page of one episode order, from page 0 while `links.next` is set.
    /// `next` is a URL on the real host, so it is read as a flag only. A 404 on
    /// page 0 is `NotFound`; on a later page it is `Err`.
    async fn tvdb_episode_pages(&self, path: &str) -> AppResult<Fetched<Vec<Episode>>> {
        let mut episodes = Vec::new();
        for page in 0..MAX_EPISODE_PAGES {
            let query = [("page", page.to_string())];
            let body: EpisodePage = if page == 0 {
                match self.tvdb_get("episodes", path, &query).await? {
                    Fetched::Found(body) => body,
                    Fetched::NotFound => return Ok(Fetched::NotFound),
                }
            } else {
                self.tvdb_get_required("episodes", path, &query).await?
            };
            episodes.extend(body.data.episodes.unwrap_or_default());
            if body.links.and_then(|links| links.next).is_none() {
                return Ok(Fetched::Found(episodes));
            }
        }
        Err(AppError::Repository(format!(
            "direct metadata: tvdb episodes: more than {MAX_EPISODE_PAGES} pages"
        )))
    }

    /// Episode pages that must exist: a 404 is `Err`.
    async fn tvdb_episode_pages_required(&self, path: &str) -> AppResult<Vec<Episode>> {
        match self.tvdb_episode_pages(path).await? {
            Fetched::Found(episodes) => Ok(episodes),
            Fetched::NotFound => Err(AppError::Repository(
                "direct metadata: tvdb episodes: 404".into(),
            )),
        }
    }

    async fn tvdb_episodes(
        &self,
        tvdb_id: i64,
        language: &str,
        original_language: &str,
    ) -> AppResult<Vec<EpisodeMetadata>> {
        let official = self
            .tvdb_episode_pages_required(&format!("/series/{tvdb_id}/episodes/official"))
            .await?;
        let language = language.trim().to_ascii_lowercase();
        let mut translated: HashMap<i64, Episode> = HashMap::new();
        if path_safe(&language) && language != original_language {
            // A missing translation page leaves the official names in place.
            let path = format!("/series/{tvdb_id}/episodes/official/{language}");
            if let Fetched::Found(episodes) = self.tvdb_episode_pages(&path).await? {
                translated = episodes
                    .into_iter()
                    .map(|episode| (episode.id, episode))
                    .collect();
            }
        }
        Ok(episodes_by_number(tvdb_id, official)
            .into_iter()
            .map(|((season_number, episode_number), episode)| {
                let local = translated.get(&episode.id);
                let pick = |local: Option<&Option<String>>, official: Option<String>| match local
                    .cloned()
                    .and_then(non_empty)
                {
                    Some(value) => value,
                    None => text(official),
                };
                EpisodeMetadata {
                    tvdb_id: episode.id,
                    tmdb_id: None,
                    episode_number,
                    name: pick(local.map(|local| &local.name), episode.name),
                    aired: air_date(episode.aired),
                    runtime_minutes: episode.runtime.unwrap_or_default(),
                    is_filler: false,
                    is_recap: false,
                    overview: pick(local.map(|local| &local.overview), episode.overview),
                    absolute_number: episode
                        .absolute_number
                        .filter(|number| *number > 0)
                        .map(|number| number.to_string())
                        .unwrap_or_default(),
                    contiguous_absolute_number: None,
                    season_number,
                    image_url: normalize_artwork_url(&text(episode.image)),
                }
            })
            .collect())
    }

    async fn tvdb_episode_orders(
        &self,
        tvdb_id: i64,
        listed: &[SeasonKind],
    ) -> AppResult<Vec<EpisodeOrderSet>> {
        let mut orders = Vec::new();
        for season_type in EXTRA_ORDERS {
            let is_listed = listed.iter().any(|kind| {
                kind.kind
                    .as_deref()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case(season_type))
            });
            if !is_listed {
                continue;
            }
            let entries = self
                .tvdb_episode_pages_required(&format!("/series/{tvdb_id}/episodes/{season_type}"))
                .await?
                .into_iter()
                .map(|episode| EpisodeOrderEntry {
                    tvdb_id: episode.id,
                    season_number: episode.season_number,
                    episode_number: episode.number,
                    absolute_number: episode.absolute_number.filter(|number| *number > 0),
                    contiguous_absolute_number: None,
                    name: text(episode.name),
                })
                .collect();
            orders.push(EpisodeOrderSet {
                season_type: season_type.to_string(),
                entries,
            });
        }
        Ok(orders)
    }

    pub(super) async fn fetch_tvdb_series(
        &self,
        tvdb_id: i64,
        language: &str,
        include_episodes: bool,
        include_episode_orders: bool,
    ) -> AppResult<Fetched<SeriesMetadata>> {
        let query = [
            ("meta", "translations".to_string()),
            ("short", "false".to_string()),
        ];
        let Fetched::Found(Envelope { data: series }) = self
            .tvdb_get::<Envelope<SeriesRecord>>(
                "series",
                &format!("/series/{tvdb_id}/extended"),
                &query,
            )
            .await?
        else {
            return Ok(Fetched::NotFound);
        };
        let original_language = text(series.original_language.clone()).to_ascii_lowercase();
        if series.is_order_randomized == Some(true) {
            tracing::info!(
                tvdb_id,
                "tvdb series has a randomized order; using official"
            );
        }

        let translations = series.translations.unwrap_or_default();
        let name_translations = translations.name_translations.unwrap_or_default();
        let in_language = |code: &Option<String>| {
            code.as_deref()
                .is_some_and(|code| code.eq_ignore_ascii_case(language.trim()))
        };
        let name = name_translations
            .iter()
            .filter(|translation| in_language(&translation.language))
            .chain(
                name_translations
                    .iter()
                    .filter(|translation| translation.is_primary == Some(true)),
            )
            .find_map(|translation| non_empty(translation.name.clone()))
            .unwrap_or_else(|| text(series.name.clone()));
        let year = series
            .year
            .and_then(|year| year.trim().parse::<i32>().ok())
            .filter(|year| *year > 0);
        let name = without_own_year(name, year); // fork (P77)
        let overview = translations
            .overview_translations
            .unwrap_or_default()
            .into_iter()
            .filter(|translation| in_language(&translation.language))
            .find_map(|translation| non_empty(translation.overview))
            .unwrap_or_else(|| text(series.overview));

        let remote_ids = series.remote_ids.unwrap_or_default();
        let tmdb_id = tmdb_remote_id(&remote_ids);
        let imdb_id = remote_id(&remote_ids, "imdb");
        let mut external_ids = vec![ExternalId::with_kind("tvdb", "series", tvdb_id.to_string())];
        external_ids
            .extend(tmdb_id.map(|id| ExternalId::with_kind("tmdb", "series", id.to_string())));
        external_ids.extend(imdb_id.map(|id| ExternalId::with_kind("imdb", "series", id)));

        let aliases = series.aliases.unwrap_or_default();
        let mut tagged_aliases = tagged_aliases(&aliases, &name_translations);
        put_original_title_first(
            &mut tagged_aliases,
            &name,
            series.name.as_deref(),
            Some(&original_language),
        );
        let artworks = series.artworks.unwrap_or_default();
        let (poster_url, background_url) = if artworks.is_empty() {
            (normalize_artwork_url(&text(series.image)), None)
        } else {
            let types = self.tvdb_artwork_types().await?;
            let poster = match non_empty(series.image) {
                Some(image) => normalize_artwork_url(&image),
                None => best_artwork(&artworks, types.series_poster, &original_language)
                    .unwrap_or_default(),
            };
            (
                poster,
                best_artwork(&artworks, types.series_background, &original_language),
            )
        };

        let seasons = series
            .seasons
            .unwrap_or_default()
            .into_iter()
            .filter(|season| {
                season
                    .kind
                    .as_ref()
                    .and_then(|kind| kind.kind.as_deref())
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("official"))
            })
            .filter_map(|season| {
                Some(SeasonMetadata {
                    tvdb_id: season.id,
                    tmdb_id: None,
                    number: season.number?,
                    label: text(season.name),
                    episode_type: "official".to_string(),
                })
            })
            .collect();

        let episodes = if include_episodes {
            self.tvdb_episodes(tvdb_id, language, &original_language)
                .await?
        } else {
            vec![]
        };
        let episode_orders = if include_episode_orders {
            self.tvdb_episode_orders(tvdb_id, &series.season_types.unwrap_or_default())
                .await?
        } else {
            vec![]
        };

        Ok(Fetched::Found(SeriesMetadata {
            external_ids,
            primary_source: "tvdb".to_string(),
            tvdb_id,
            tmdb_id,
            sort_name: name.clone(),
            name,
            slug: text(series.slug),
            year,
            content_status: text(series.status.and_then(|status| status.name)),
            first_aired: air_date(series.first_aired),
            overview,
            network: non_empty(series.original_network.and_then(|network| network.name))
                .or_else(|| non_empty(series.latest_network.and_then(|network| network.name)))
                .unwrap_or_default(),
            runtime_minutes: series.average_runtime.unwrap_or_default(),
            poster_url,
            background_url,
            original_language: Some(original_language).filter(|code| !code.is_empty()),
            country: text(series.original_country),
            aliases: aliases
                .iter()
                .filter_map(|alias| non_empty(alias.name.clone()))
                .collect(),
            tagged_aliases,
            seasons,
            episodes,
            episode_orders,
            credits: credits(series.characters.unwrap_or_default()),
            genres: series
                .genres
                .unwrap_or_default()
                .into_iter()
                .filter_map(|genre| non_empty(genre.name))
                .collect(),
            content_ratings: content_ratings(series.content_ratings.unwrap_or_default()),
            ..Default::default()
        }))
    }

    /// `/search/remoteid/{id}` -> first `series.id`; empty or 404 -> `None`.
    pub(super) async fn tvdb_series_id_by_remote(&self, remote_id: &str) -> AppResult<Option<i64>> {
        Ok(self
            .tvdb_series_ids_by_remote(remote_id)
            .await?
            .first()
            .copied())
    }

    /// A TMDB TV id through `/search/remoteid`: that search matches any remote
    /// source (TV Maze ids are numeric too), so a hit counts only when its
    /// `/series/{id}/extended` lists this TMDB id. Unconfirmed -> `None`.
    pub(super) async fn tvdb_series_id_by_tmdb(&self, tmdb_id: i64) -> AppResult<Option<i64>> {
        for tvdb_id in self.tvdb_series_ids_by_remote(&tmdb_id.to_string()).await? {
            let Fetched::Found(envelope) = self
                .tvdb_get::<Envelope<RemoteIdsRecord>>(
                    "series remote ids",
                    &format!("/series/{tvdb_id}/extended"),
                    &[],
                )
                .await?
            else {
                continue;
            };
            let tmdb = tmdb_id.to_string();
            if envelope
                .data
                .remote_ids
                .unwrap_or_default()
                .iter()
                .any(|id| {
                    id.source_name
                        .as_deref()
                        .is_some_and(|name| name.to_ascii_lowercase().contains("themoviedb"))
                        && id.id.as_deref().map(str::trim) == Some(tmdb.as_str())
                })
            {
                return Ok(Some(tvdb_id));
            }
        }
        Ok(None)
    }

    /// Every `series.id` that `/search/remoteid/{id}` answers, in order; 404 -> empty.
    async fn tvdb_series_ids_by_remote(&self, remote_id: &str) -> AppResult<Vec<i64>> {
        let remote_id = remote_id.trim();
        if !path_safe(remote_id) {
            return Ok(Vec::new());
        }
        let hits = match self
            .tvdb_get::<Envelope<Option<Vec<RemoteIdHit>>>>(
                "remote id",
                &format!("/search/remoteid/{remote_id}"),
                &[],
            )
            .await?
        {
            Fetched::Found(envelope) => envelope.data.unwrap_or_default(),
            Fetched::NotFound => return Ok(Vec::new()),
        };
        Ok(hits
            .into_iter()
            .filter_map(|hit| hit.series.and_then(|series| series.id))
            .filter(|id| *id > 0)
            .collect())
    }

    /// `/search?type=series`, first 20 hits in TVDB's order. A 404 is `Err`: the endpoint is fixed.
    pub(super) async fn tvdb_search_series(
        &self,
        query: &str,
        year: Option<i32>,
        language: &str,
    ) -> AppResult<Vec<TvdbSeriesHit>> {
        let mut params = vec![
            ("query", query.trim().to_string()),
            ("type", "series".to_string()),
        ];
        params.extend(year.map(|year| ("year", year.to_string())));
        params.push(("limit", "20".to_string()));
        let found: Envelope<Option<Vec<SearchRecord>>> =
            self.tvdb_get_required("search", "/search", &params).await?;
        let language = language.trim().to_ascii_lowercase();
        Ok(found
            .data
            .unwrap_or_default()
            .into_iter()
            .filter_map(|record| series_hit(record, &language))
            .collect())
    }

    /// fork (P77): a series' TVDB score (its popularity), 0.0 when TVDB has none.
    pub(super) async fn tvdb_series_score(&self, tvdb_id: i64) -> AppResult<f64> {
        Ok(
            match self
                .tvdb_get::<Envelope<ScoreRecord>>("series", &format!("/series/{tvdb_id}"), &[])
                .await?
            {
                Fetched::Found(envelope) => envelope.data.score.unwrap_or_default(),
                Fetched::NotFound => 0.0,
            },
        )
    }

    /// `/movies/{id}/extended` remote ids; `Ok(None)` without a TVDB key.
    pub(super) async fn tvdb_movie_tmdb_id(&self, tvdb_movie_id: i64) -> AppResult<Option<i64>> {
        if self.config.tvdb_api_key.is_none() || tvdb_movie_id <= 0 {
            return Ok(None);
        }
        Ok(
            match self
                .tvdb_get::<Envelope<RemoteIdsRecord>>(
                    "movie",
                    &format!("/movies/{tvdb_movie_id}/extended"),
                    &[],
                )
                .await?
            {
                Fetched::Found(envelope) => {
                    tmdb_remote_id(&envelope.data.remote_ids.unwrap_or_default())
                }
                Fetched::NotFound => None,
            },
        )
    }
}

#[cfg(test)]
#[path = "tvdb_tests.rs"]
mod tests;
