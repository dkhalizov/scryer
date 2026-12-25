use std::time::{Duration, Instant};

use scryer_application::{
    EpisodeMetadata, MetadataGateway, MovieTitleRef, SeriesMetadata, SeriesTitleRef,
};
use scryer_domain::TaggedAlias;
use serde_json::json;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::token_is_stale;
use crate::direct::SeriesSource;
use crate::direct::test_support::{Mocks, fixture, mount_tvdb_invented_show};

const SHOW: i64 = 920001;
const SHOW_SMG: i64 = 2199024175553;
const SHOW_PATH: &str = "/series/920001/extended";

fn by_tvdb(tvdb_id: i64) -> SeriesTitleRef {
    SeriesTitleRef {
        tvdb_id: Some(tvdb_id),
        ..Default::default()
    }
}

async fn invented_show() -> Mocks {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    mocks
}

async fn fetch_show(mocks: &Mocks, language: &str, include_orders: bool) -> SeriesMetadata {
    let mut result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(SHOW)], language, true, include_orders)
        .await
        .unwrap();
    result.by_ref_index.remove(&0).expect("series found")
}

fn episodes(series: &SeriesMetadata, season: i32, number: i32) -> Vec<&EpisodeMetadata> {
    series
        .episodes
        .iter()
        .filter(|episode| episode.season_number == season && episode.episode_number == number)
        .collect()
}

fn episode(series: &SeriesMetadata, season: i32, number: i32) -> &EpisodeMetadata {
    let found = episodes(series, season, number);
    assert_eq!(found.len(), 1, "S{season:02}E{number:02}");
    found[0]
}

/// A mock that wins over `mount_tvdb_invented_show`'s mocks for the same route.
fn first(builder: wiremock::MockBuilder, response: ResponseTemplate) -> Mock {
    builder.respond_with(response).with_priority(1)
}

fn login_mock(expected: u64) -> Mock {
    first(
        Mock::given(method("POST")).and(path("/login")),
        ResponseTemplate::new(200)
            .set_body_json(json!({"status": "success", "data": {"token": "test-tvdb-token"}})),
    )
    .expect(expected)
}

#[tokio::test]
async fn tvdb_logs_in_once_for_concurrent_callers() {
    let mocks = Mocks::start().await;
    login_mock(1).mount(&mocks.tvdb).await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    let gateway = mocks.gateway(SeriesSource::Tvdb);
    let refs = [by_tvdb(SHOW)];

    let (left, right) = tokio::join!(
        gateway.get_series_titles(&refs, "eng", false, false),
        gateway.get_series_titles(&refs, "eng", false, false),
    );

    assert!(left.unwrap().by_ref_index.contains_key(&0));
    assert!(right.unwrap().by_ref_index.contains_key(&0));
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn tvdb_relogs_in_once_on_401() {
    let mocks = Mocks::start().await;
    login_mock(2).mount(&mocks.tvdb).await;
    first(
        Mock::given(method("GET")).and(path(SHOW_PATH)),
        ResponseTemplate::new(401),
    )
    .up_to_n_times(1)
    .expect(1)
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(SHOW)], "eng", false, false)
        .await
        .unwrap();

    assert_eq!(result.by_ref_index[&0].tvdb_id, SHOW);
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn tvdb_second_401_is_err() {
    let mocks = Mocks::start().await;
    login_mock(2).mount(&mocks.tvdb).await;
    first(
        Mock::given(method("GET")).and(path(SHOW_PATH)),
        ResponseTemplate::new(401),
    )
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(SHOW)], "eng", false, false)
        .await;

    assert!(result.is_err());
    mocks.tvdb.verify().await;
}

#[test]
fn tvdb_token_staleness() {
    let day = Duration::from_secs(24 * 60 * 60);
    let issued = Instant::now();
    assert!(!token_is_stale(issued, issued + 24 * day));
    assert!(token_is_stale(issued, issued + 25 * day));
}

#[tokio::test]
async fn tvdb_series_maps_invented_show() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    assert_eq!(show.smg_id, Some(SHOW_SMG));
    assert_eq!(show.tvdb_id, SHOW);
    assert_eq!(show.tmdb_id, Some(930001));
    assert_eq!(show.primary_source, "tvdb");
    assert_eq!(show.name, "Invented Show");
    assert_eq!(show.year, Some(2024));
    assert_eq!(show.first_aired, "2024-01-10");
    assert_eq!(show.content_status, "Continuing");
    assert_eq!(show.original_language.as_deref(), Some("eng"));
    assert_eq!(show.country, "usa");
    assert_eq!(show.network, "Invented Network");
    assert_eq!(show.runtime_minutes, 42);
    assert_eq!(show.genres, ["Drama"]);
    assert_eq!(
        show.poster_url,
        "https://artworks.thetvdb.com/banners/v4/series/920001/posters/invented-show.jpg"
    );
    assert_eq!(show.aliases, ["Выдуманное шоу"]);
    for (name, language) in [("Выдуманное шоу", "rus"), ("Вигадане шоу", "ukr")]
    {
        let alias = TaggedAlias {
            name: name.to_string(),
            language: language.to_string(),
            country: None,
        };
        assert!(show.tagged_aliases.contains(&alias), "{name}");
    }
    let external = show
        .external_ids
        .iter()
        .map(|id| {
            format!(
                "{}:{}:{}",
                id.source,
                id.kind.as_deref().unwrap_or(""),
                id.value
            )
        })
        .collect::<Vec<_>>();
    for expected in [
        "smg:title:2199024175553",
        "tvdb:series:920001",
        "tmdb:series:930001",
        "imdb:series:tt9200001",
    ] {
        assert!(
            external.iter().any(|id| id == expected),
            "{expected} in {external:?}"
        );
    }
    assert_eq!(show.content_ratings.len(), 1);
    assert_eq!(show.content_ratings[0].country, "usa");
    assert_eq!(show.content_ratings[0].certifications[0].value, "TV-14");
    let credits = show
        .credits
        .iter()
        .map(|credit| (credit.kind.as_str(), credit.person_name.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        credits,
        [
            ("cast", "Invented Actor"),
            ("director", "Invented Director")
        ]
    );
    assert_eq!(show.credits[0].character_name, "Invented Role");
}

#[tokio::test]
async fn tvdb_seasons_official_only_and_empty_season_kept() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    let numbers = show
        .seasons
        .iter()
        .map(|season| season.number)
        .collect::<Vec<_>>();
    assert_eq!(numbers, [0, 1, 2]);
    assert!(
        show.seasons
            .iter()
            .all(|season| season.episode_type == "official")
    );
    assert!(episodes(&show, 2, 1).is_empty());
}

#[tokio::test]
async fn tvdb_episode_paging_follows_links_next() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    assert_eq!(episode(&show, 1, 5).tvdb_id, 7000005);
}

#[tokio::test]
async fn tvdb_episode_paging_cap_is_err() {
    let mocks = Mocks::start().await;
    first(
        Mock::given(method("GET")).and(path("/series/920001/episodes/official")),
        ResponseTemplate::new(200).set_body_json(json!({
            "status": "success",
            "data": { "series": { "id": SHOW }, "episodes": [] },
            "links": {
                "prev": null,
                "self": "https://api4.thetvdb.com/v4/series/920001/episodes/official?page=0",
                "next": "https://api4.thetvdb.com/v4/series/920001/episodes/official?page=1",
                "total_items": 0,
                "page_size": 500,
            },
        })),
    )
    .expect(100)
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(SHOW)], "eng", true, false)
        .await;

    assert!(result.is_err());
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn tvdb_null_numbers_are_skipped() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    assert!(
        show.episodes
            .iter()
            .all(|episode| episode.tvdb_id != 7000050)
    );
    assert_eq!(show.episodes.len(), 6);
}

#[tokio::test]
async fn tvdb_duplicate_episode_keeps_lowest_id() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    let pilot = episode(&show, 1, 1);
    assert_eq!(pilot.tvdb_id, 7000001);
    assert_eq!(pilot.name, "Pilot Invented");
}

#[tokio::test]
async fn tvdb_future_air_date_kept_missing_is_empty() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    assert_eq!(episode(&show, 1, 3).aired, "2099-01-01");
    assert_eq!(episode(&show, 1, 4).aired, "");
    assert_eq!(episode(&show, 1, 1).aired, "2024-01-10");
}

#[tokio::test]
async fn tvdb_blank_translation_falls_back_to_official_name() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "rus", false).await;

    assert_eq!(episode(&show, 1, 1).name, "Выдуманный пилот");
    // Null in the translated page.
    assert_eq!(episode(&show, 1, 2).name, "Second Invented");
    // Empty string in the translated page.
    assert_eq!(episode(&show, 1, 4).name, "Fourth Invented");
    assert_eq!(episode(&show, 1, 1).overview, "The invented pilot.");
}

#[tokio::test]
async fn tvdb_specials_included() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    let special = episode(&show, 0, 1);
    assert_eq!(special.tvdb_id, 7000010);
    assert_eq!(special.season_number, 0);
}

#[tokio::test]
async fn tvdb_include_episodes_false_is_one_series_call() {
    let mocks = Mocks::start().await;
    first(
        Mock::given(method("GET")).and(path_regex(r"^/series/920001/episodes/")),
        ResponseTemplate::new(500),
    )
    .expect(0)
    .mount(&mocks.tvdb)
    .await;
    first(
        Mock::given(method("GET")).and(path(SHOW_PATH)),
        ResponseTemplate::new(200).set_body_json(fixture("tvdb/series_920001_extended.json")),
    )
    .expect(1)
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(SHOW)], "eng", false, false)
        .await
        .unwrap();

    assert!(result.by_ref_index[&0].episodes.is_empty());
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn tvdb_episode_orders_only_when_listed() {
    let mocks = Mocks::start().await;
    first(
        Mock::given(method("GET")).and(path_regex(
            r"^/series/920001/episodes/(dvd|alternate|absolute)",
        )),
        ResponseTemplate::new(500),
    )
    .expect(0)
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let show = fetch_show(&mocks, "eng", true).await;

    assert!(show.episode_orders.is_empty());
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn tvdb_episode_orders_fetch_listed_types() {
    let mocks = Mocks::start().await;
    let mut series = fixture("tvdb/series_920001_extended.json");
    series["data"]["seasonTypes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": 2, "name": "DVD Order", "type": "dvd", "alternateName": null}));
    first(
        Mock::given(method("GET")).and(path(SHOW_PATH)),
        ResponseTemplate::new(200).set_body_json(series),
    )
    .mount(&mocks.tvdb)
    .await;
    let mut dvd = fixture("tvdb/episodes_920001_official_p1.json");
    dvd["data"]["episodes"][0]["number"] = json!(1);
    first(
        Mock::given(method("GET")).and(path("/series/920001/episodes/dvd")),
        ResponseTemplate::new(200).set_body_json(dvd),
    )
    .expect(1)
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let show = fetch_show(&mocks, "eng", true).await;

    assert_eq!(show.episode_orders.len(), 1);
    assert_eq!(show.episode_orders[0].season_type, "dvd");
    let entry = &show.episode_orders[0].entries[0];
    assert_eq!(entry.tvdb_id, 7000005);
    assert_eq!(
        (entry.season_number, entry.episode_number),
        (Some(1), Some(1))
    );
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn tvdb_background_picks_highest_score_original_language() {
    let mocks = invented_show().await;
    let show = fetch_show(&mocks, "eng", false).await;

    assert_eq!(
        show.background_url.as_deref(),
        Some("https://artworks.thetvdb.com/banners/v4/series/920001/backgrounds/eng-high.jpg")
    );
}

#[tokio::test]
async fn tvdb_series_404_is_missing() {
    let mocks = invented_show().await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(920009)], "eng", true, false)
        .await
        .unwrap();

    assert!(result.by_ref_index.is_empty());
    assert_eq!(result.missing_ref_indexes, [0]);
}

#[tokio::test]
async fn tvdb_series_503_is_err() {
    let mocks = Mocks::start().await;
    first(
        Mock::given(method("GET")).and(path(SHOW_PATH)),
        ResponseTemplate::new(503),
    )
    .mount(&mocks.tvdb)
    .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb(SHOW)], "eng", true, false)
        .await;

    assert!(result.is_err());
}

async fn mount_tvdb_movie(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/movies/950001/extended"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tvdb/movie_950001_extended.json")),
        )
        .mount(server)
        .await;
}

/// The `resolve_movie_titles` half goes through T2's `resolve_movie_ref`.
#[tokio::test]
async fn tvdb_movie_tmdb_id_reads_remote_ids() {
    let mocks = invented_show().await;
    mount_tvdb_movie(&mocks.tvdb).await;
    let gateway = mocks.gateway(SeriesSource::Tvdb);

    assert_eq!(
        gateway.tvdb_movie_tmdb_id(950001).await.unwrap(),
        Some(910001)
    );
    assert_eq!(gateway.tvdb_movie_tmdb_id(950009).await.unwrap(), None);

    let resolutions = gateway
        .resolve_movie_titles(
            &[MovieTitleRef {
                tvdb_id: Some(950001),
                ..Default::default()
            }],
            false,
        )
        .await
        .unwrap();
    assert_eq!(resolutions[0].smg_id, Some(1099512537777));
}

#[tokio::test]
async fn tvdb_movie_tmdb_id_without_key_is_none() {
    let mocks = Mocks::start().await;
    mount_tvdb_movie(&mocks.tvdb).await;

    let gateway = mocks.gateway(SeriesSource::Tmdb);

    assert_eq!(gateway.tvdb_movie_tmdb_id(950001).await.unwrap(), None);
}

// fork (P77): TVDB tells same-named series apart as "Name (Year)"; a hit drops its own year.
#[test]
fn search_hit_drops_its_own_year_suffix() {
    let record: super::SearchRecord = serde_json::from_value(json!({
        "tvdb_id": "940001",
        "name": "Quarry (2020)",
        "year": "2020",
        "aliases": ["Quarry (2020)", "Quarry (UK)", "Quarry (2019)"],
        "translations": { "eng": "Quarry (2020)" },
    }))
    .unwrap();

    let hit = super::series_hit(record, "eng").unwrap();

    assert_eq!(hit.name, "Quarry");
    assert_eq!(hit.aliases, ["Quarry", "Quarry (UK)", "Quarry (2019)"]);
    assert_eq!(hit.translations, ["Quarry"]);
}

// fork (P148)
#[test]
fn search_hit_without_a_thumbnail_keeps_the_full_poster() {
    let poster = "https://artworks.thetvdb.com/banners/v4/series/940001/posters/quarry.jpg";
    for thumbnail in [json!(null), json!(""), json!("  ")] {
        let record: super::SearchRecord = serde_json::from_value(json!({
            "tvdb_id": "940001",
            "image_url": poster,
            "thumbnail": thumbnail,
        }))
        .unwrap();

        let hit = super::series_hit(record, "eng").unwrap();

        assert_eq!(hit.image_url.as_deref(), Some(poster), "{thumbnail}");
    }
}
