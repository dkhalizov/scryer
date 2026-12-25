use scryer_application::{MetadataGateway, MetadataSearchItem, MetadataSearchQuery};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::direct::test_support::{Mocks, fixture, mount_tvdb_invented_show, mount_tvdb_login};
use crate::direct::{DirectId, SeriesSource};

const SHOW_SMG: i64 = 2199024175553;
const LOCAL_SHOW_SMG: i64 = 3298535813330;

fn series_query(text: &str, year: Option<i32>, tvdb_id: Option<&str>) -> MetadataSearchQuery {
    MetadataSearchQuery {
        query: text.to_string(),
        type_hint: "series".to_string(),
        year,
        imdb_id: None,
        tmdb_id: None,
        tvdb_id: tvdb_id.map(str::to_string),
    }
}

async fn mount_tvdb_search(server: &MockServer, expected_calls: u64) {
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("type", "series"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tvdb/search_series_invented.json")),
        )
        .expect(expected_calls)
        .mount(server)
        .await;
}

async fn mount_tmdb_tv_search(server: &MockServer, expected_calls: u64) {
    Mock::given(method("GET"))
        .and(path("/search/tv"))
        .and(query_param("include_adult", "false"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tmdb/search_tv_invented.json")),
        )
        .expect(expected_calls)
        .mount(server)
        .await;
}

async fn mount_tmdb_external_ids(server: &MockServer) {
    for show in [930001, 930002] {
        Mock::given(method("GET"))
            .and(path(format!("/tv/{show}/external_ids")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(fixture(&format!("tmdb/tv_{show}_external_ids.json"))),
            )
            .mount(server)
            .await;
    }
}

async fn batch(
    mocks: &Mocks,
    source: SeriesSource,
    query: &MetadataSearchQuery,
) -> Vec<MetadataSearchItem> {
    let mut answer = mocks
        .gateway(source)
        .search_titles_batch(std::slice::from_ref(query), "series", "eng", false)
        .await
        .unwrap();
    answer.remove(query).unwrap()
}

#[tokio::test]
async fn series_search_routes_by_source() {
    let tvdb_mode = Mocks::start().await;
    mount_tvdb_login(&tvdb_mode.tvdb, "test-tvdb-token").await;
    mount_tvdb_search(&tvdb_mode.tvdb, 1).await;
    mount_tmdb_tv_search(&tvdb_mode.tmdb, 0).await;

    let items = tvdb_mode
        .gateway(SeriesSource::Tvdb)
        .search_titles("Invented Show", "series", 10, "eng", None)
        .await
        .unwrap();

    tvdb_mode.tvdb.verify().await;
    tvdb_mode.tmdb.verify().await;
    assert_eq!(
        items
            .iter()
            .map(|item| item.tvdb_id.as_str())
            .collect::<Vec<_>>(),
        ["920004", "920003", "920001"]
    );
    assert!(
        items
            .iter()
            .all(|item| item.primary_source.as_deref() == Some("tvdb")
                && item.type_hint.as_deref() == Some("series"))
    );
    assert_eq!(items[2].smg_id, Some(SHOW_SMG));
    assert_eq!(items[2].year, Some(2024));
    assert_eq!(items[2].status.as_deref(), Some("Continuing"));
    assert_eq!(
        items[0].poster_url.as_deref(),
        Some(
            "https://artworks.thetvdb.com/banners/v4/series/920004/posters/invented-showcase_t.jpg"
        )
    );
    assert_eq!(items[1].poster_url, None);

    let tmdb_mode = Mocks::start().await;
    mount_tvdb_search(&tmdb_mode.tvdb, 0).await;
    mount_tmdb_tv_search(&tmdb_mode.tmdb, 1).await;
    mount_tmdb_external_ids(&tmdb_mode.tmdb).await;

    let items = tmdb_mode
        .gateway(SeriesSource::Tmdb)
        .search_titles("Invented Show", "series", 10, "eng", None)
        .await
        .unwrap();

    tmdb_mode.tvdb.verify().await;
    tmdb_mode.tmdb.verify().await;
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0].smg_id, Some(LOCAL_SHOW_SMG));
    assert_eq!(items[0].tvdb_id, "");
    assert_eq!(items[0].language.as_deref(), Some("ukr"));
    assert_eq!(items[1].smg_id, Some(SHOW_SMG));
    assert_eq!(items[1].tvdb_id, "920001");
    assert!(
        items
            .iter()
            .all(|item| item.primary_source.as_deref() == Some("tmdb"))
    );
}

#[tokio::test]
async fn series_search_batch_id_query_is_single_safe_item() {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    mount_tvdb_search(&mocks.tvdb, 0).await;

    let items = batch(
        &mocks,
        SeriesSource::Tvdb,
        &series_query("Invented Show", Some(2024), Some("920001")),
    )
    .await;

    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].auto_match_safe);
    assert_eq!(items[0].auto_match_signals, ["external_id:tvdb"]);
    assert_eq!(items[0].tvdb_id, "920001");
    assert_eq!(items[0].smg_id, Some(SHOW_SMG));
    assert_eq!(items[0].primary_source.as_deref(), Some("tvdb"));
    mocks.tvdb.verify().await;
    // Search reads no TVmaze aliases: a scan neither waits on its rate nor fails with it.
    assert!(mocks.tvmaze.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn series_search_batch_text_query_uses_auto_match_rule() {
    let mocks = Mocks::start().await;
    mount_tvdb_login(&mocks.tvdb, "test-tvdb-token").await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("query", "Invented Show"))
        .and(query_param("type", "series"))
        .and(query_param("year", "2024"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tvdb/search_series_invented.json")),
        )
        .expect(1)
        .mount(&mocks.tvdb)
        .await;

    let items = batch(
        &mocks,
        SeriesSource::Tvdb,
        &series_query("Invented Show", Some(2024), None),
    )
    .await;

    // TVDB lists "Invented Showcase" and the 1998 show first; the one safe match still leads.
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].smg_id, Some(SHOW_SMG));
    assert_eq!(items[0].tvdb_id, "920001");
    assert!(items[0].auto_match_safe);
    assert_eq!(items[0].auto_match_signals, ["exact_title", "year"]);
    assert!(
        items[1..].iter().all(|item| !item.auto_match_safe),
        "{items:?}"
    );
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn series_search_multi_returns_both_halves() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/search/movie"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tmdb/search_movie_invented.json")),
        )
        .mount(&mocks.tmdb)
        .await;
    mount_tvdb_login(&mocks.tvdb, "test-tvdb-token").await;
    mount_tvdb_search(&mocks.tvdb, 1).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .search_titles_multi("Invented", 10, "eng")
        .await
        .unwrap();

    assert!(!result.movies.is_empty());
    assert!(!result.series.is_empty());
    assert!(result.anime.is_empty());
    assert_eq!(
        result.series[2].smg_id,
        Some(DirectId::TvdbSeries(920001).encode())
    );
    mocks.tvdb.verify().await;
}

// fork (P77): a yearless folder whose name two TVDB series share takes the one with the higher
// TVDB score; TVDB names the newer one "Quarry (2020)", which matches once its year is dropped.
#[tokio::test]
async fn series_search_batch_yearless_shared_name_takes_higher_tvdb_score() {
    let mocks = Mocks::start().await;
    mount_tvdb_login(&mocks.tvdb, "test-tvdb-token").await;
    let record = |tvdb_id: &str, name: &str, year: &str| serde_json::json!({ "tvdb_id": tvdb_id, "name": name, "year": year, "type": "series" });
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("query", "Quarry"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "data": [
                record("940002", "Quarry", "2009"),
                record("940001", "Quarry (2020)", "2020"),
            ],
        })))
        .expect(1)
        .mount(&mocks.tvdb)
        .await;
    for (show, score) in [(940001, 900.0), (940002, 40.0)] {
        Mock::given(method("GET"))
            .and(path(format!("/series/{show}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "success",
                "data": { "id": show, "score": score },
            })))
            .expect(1)
            .mount(&mocks.tvdb)
            .await;
    }

    let items = batch(
        &mocks,
        SeriesSource::Tvdb,
        &series_query("Quarry", None, None),
    )
    .await;

    assert_eq!(items[0].tvdb_id, "940001", "{items:?}");
    assert_eq!(items[0].name, "Quarry");
    assert!(items[0].auto_match_safe);
    assert!(!items[1].auto_match_safe);
    mocks.tvdb.verify().await;
}
