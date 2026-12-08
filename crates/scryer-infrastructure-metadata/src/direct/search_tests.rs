use scryer_application::{MetadataGateway, MetadataSearchItem, MetadataSearchQuery};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::direct::test_support::{Mocks, fixture};
use crate::direct::{DirectId, SeriesSource};

const PICTURE_SMG: i64 = 1099512537777;

fn movie_query(text: &str, year: Option<i32>, tmdb_id: Option<&str>) -> MetadataSearchQuery {
    MetadataSearchQuery {
        query: text.to_string(),
        type_hint: "movie".to_string(),
        year,
        imdb_id: None,
        tmdb_id: tmdb_id.map(str::to_string),
        tvdb_id: None,
    }
}

async fn mount_search(server: &MockServer, body: serde_json::Value, expected_calls: u64) {
    Mock::given(method("GET"))
        .and(path("/search/movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(expected_calls)
        .mount(server)
        .await;
}

async fn batch(mocks: &Mocks, query: &MetadataSearchQuery) -> Vec<MetadataSearchItem> {
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let mut answer = gateway
        .search_titles_batch(std::slice::from_ref(query), "movie", "eng", false)
        .await
        .unwrap();
    answer.remove(query).unwrap()
}

#[tokio::test]
async fn movie_search_batch_id_query_is_single_safe_item() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/910001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("tmdb/movie_910001.json")))
        .mount(&mocks.tmdb)
        .await;
    mount_search(&mocks.tmdb, fixture("tmdb/search_movie_invented.json"), 0).await;

    let items = batch(
        &mocks,
        &movie_query("Invented Picture", Some(2001), Some("910001")),
    )
    .await;

    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].auto_match_safe);
    assert_eq!(items[0].auto_match_signals, ["external_id:tmdb"]);
    assert_eq!(items[0].smg_id, Some(PICTURE_SMG));
    assert_eq!(items[0].name, "Invented Picture");
    mocks.tmdb.verify().await;
}

#[tokio::test]
async fn movie_search_batch_id_404_falls_back_to_text() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/910001"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&mocks.tmdb)
        .await;
    mount_search(&mocks.tmdb, fixture("tmdb/search_movie_invented.json"), 1).await;

    let items = batch(
        &mocks,
        &movie_query("Invented Picture", Some(2001), Some("910001")),
    )
    .await;

    assert_eq!(items.len(), 3);
    assert_eq!(items[0].smg_id, Some(PICTURE_SMG));
    assert!(items[0].auto_match_safe);
    assert_eq!(items[0].auto_match_signals, ["exact_title", "year"]);
    mocks.tmdb.verify().await;
}

#[tokio::test]
async fn movie_search_batch_text_query_uses_auto_match_rule() {
    let mocks = Mocks::start().await;
    mount_search(&mocks.tmdb, fixture("tmdb/search_movie_invented.json"), 1).await;

    let items = batch(&mocks, &movie_query("Invented Picture", Some(2001), None)).await;

    // The fixture lists the more popular "Invented Pictures" first; the safe match still leads.
    assert_eq!(items[0].smg_id, Some(PICTURE_SMG));
    assert!(items[0].auto_match_safe);
    assert_eq!(items[0].primary_source.as_deref(), Some("tmdb"));
    assert!(
        items[1..].iter().all(|item| !item.auto_match_safe),
        "{items:?}"
    );
}

#[tokio::test]
async fn movie_search_sends_include_adult_false_and_year() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/search/movie"))
        .and(query_param("query", "Invented Picture"))
        .and(query_param("year", "2001"))
        .and(query_param("language", "en-US"))
        .and(query_param("include_adult", "false"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tmdb/search_movie_invented.json")),
        )
        .expect(1)
        .mount(&mocks.tmdb)
        .await;

    let items = batch(&mocks, &movie_query("Invented Picture", Some(2001), None)).await;

    assert!(!items.is_empty());
    mocks.tmdb.verify().await;
}

#[tokio::test]
async fn movie_search_503_is_err() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/search/movie"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&mocks.tmdb)
        .await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let query = movie_query("Invented Picture", Some(2001), None);

    let batch = gateway
        .search_titles_batch(std::slice::from_ref(&query), "movie", "eng", false)
        .await;
    let rich = gateway
        .search_titles("Invented Picture", "movie", 10, "eng", None)
        .await;

    assert!(batch.is_err());
    assert!(rich.is_err());
}

#[tokio::test]
async fn movie_search_rich_clamps_and_maps() {
    let mocks = Mocks::start().await;
    let many = (0..60)
        .map(|index| json!({ "id": 910100 + index, "title": format!("Invented Reel {index}") }))
        .collect::<Vec<_>>();
    Mock::given(method("GET"))
        .and(path("/search/movie"))
        .and(query_param("query", "Invented Reel"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "page": 1, "results": many })),
        )
        .mount(&mocks.tmdb)
        .await;
    mount_search(&mocks.tmdb, fixture("tmdb/search_movie_invented.json"), 2).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let three = gateway
        .search_titles("Invented Picture", "movie", 3, "eng", None)
        .await
        .unwrap();
    let one = gateway
        .search_titles("Invented Picture", "movie", 0, "eng", None)
        .await
        .unwrap();
    let capped = gateway
        .search_titles("Invented Reel", "movie", 500, "eng", None)
        .await
        .unwrap();

    assert_eq!(one.len(), 1);
    assert_eq!(capped.len(), 50);
    let first = &one[0];
    assert_eq!(first.primary_source.as_deref(), Some("tmdb"));
    assert_eq!(first.smg_id, Some(DirectId::TmdbMovie(910004).encode()));
    assert_eq!(first.tvdb_id, "");
    assert_eq!(first.name, "Invented Pictures");
    assert_eq!(first.type_hint.as_deref(), Some("movie"));
    assert_eq!(first.year, Some(2001));
    assert_eq!(first.language.as_deref(), Some("eng"));
    assert_eq!(first.popularity, Some(80.0));
    assert_eq!(first.poster_url, None);
    assert_eq!(three[1].smg_id, Some(PICTURE_SMG));
    assert_eq!(
        three[1].poster_url.as_deref(),
        Some("https://image.tmdb.org/t/p/original/inv-poster.jpg")
    );
    mocks.tmdb.verify().await;
}

// fork (P77): TMDB's `year` matches any release date, so hits from the asked year lead.
#[tokio::test]
async fn movie_search_rich_puts_the_asked_year_first() {
    let mocks = Mocks::start().await;
    mount_search(
        &mocks.tmdb,
        json!({ "page": 1, "results": [
            { "id": 930402, "title": "The Beacon", "release_date": "2018-05-01" },
            { "id": 930401, "title": "The Beacon", "release_date": "2019-10-18" },
            { "id": 930403, "title": "The Beacon Keeper", "release_date": "2019-02-01" },
        ] }),
        1,
    )
    .await;

    let items = mocks
        .gateway(SeriesSource::Tmdb)
        .search_titles("The Beacon", "movie", 10, "eng", Some(2019))
        .await
        .unwrap();

    let years = items.iter().map(|item| item.year).collect::<Vec<_>>();
    assert_eq!(years, [Some(2019), Some(2019), Some(2018)]);
    assert_eq!(items[0].smg_id, Some(DirectId::TmdbMovie(930401).encode()));
    mocks.tmdb.verify().await;
}
