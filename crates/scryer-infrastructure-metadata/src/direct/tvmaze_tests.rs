use scryer_application::{MetadataGateway, SeriesTitleRef};
use scryer_domain::TaggedAlias;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::direct::SeriesSource;
use crate::direct::test_support::{Mocks, fixture, mount_tvdb_invented_show};

/// The lookup answers 301 to `/shows/940001` as the live API does; the show and
/// its akas come from the fixtures. Each route expects exactly one hit.
async fn mount_tvmaze_invented_show(server: &MockServer, key: &str, value: &str) {
    Mock::given(method("GET"))
        .and(path("/lookup/shows"))
        .and(query_param(key, value))
        .respond_with(ResponseTemplate::new(301).insert_header(
            "Location",
            format!("{}/shows/940001", server.uri()).as_str(),
        ))
        .expect(1)
        .mount(server)
        .await;
    for (route, body) in [
        ("/shows/940001", "show_940001"),
        ("/shows/940001/akas", "akas_940001"),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(fixture(&format!("tvmaze/{body}.json"))),
            )
            .expect(1)
            .mount(server)
            .await;
    }
}

fn alias(name: &str, language: &str, country: &str) -> TaggedAlias {
    TaggedAlias {
        name: name.to_string(),
        language: language.to_string(),
        country: Some(country.to_string()),
    }
}

fn by_tvdb() -> SeriesTitleRef {
    SeriesTitleRef {
        tvdb_id: Some(920001),
        ..Default::default()
    }
}

#[tokio::test]
async fn tvmaze_aliases_keep_ru_and_ua_cyrillic_only() {
    let mocks = Mocks::start().await;
    mount_tvmaze_invented_show(&mocks.tvmaze, "thetvdb", "920001").await;

    let aliases = mocks
        .gateway(SeriesSource::Tvdb)
        .tvmaze_aliases(Some(920001), Some("tt9200001"))
        .await
        .unwrap();

    assert_eq!(
        aliases,
        [
            alias("Выдуманное шоу", "rus", "RU"),
            alias("Вигадане шоу", "ukr", "UA"),
        ]
    );
    mocks.tvmaze.verify().await;
}

#[tokio::test]
async fn tvmaze_lookup_404_is_no_aliases() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/lookup/shows"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&mocks.tvmaze)
        .await;

    let aliases = mocks
        .gateway(SeriesSource::Tvdb)
        .tvmaze_aliases(Some(920001), None)
        .await
        .unwrap();

    assert!(aliases.is_empty());
    mocks.tvmaze.verify().await;
}

#[tokio::test]
async fn tvmaze_503_fails_series_fetch() {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    Mock::given(method("GET"))
        .and(path("/lookup/shows"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&mocks.tvmaze)
        .await;

    let failed = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb()], "eng", true, false)
        .await;
    assert!(
        failed.is_err(),
        "TVmaze 503 must fail the fetch: {failed:?}"
    );

    // Unmatched TVmaze requests now 404: the same fetch succeeds, so the Err
    // above came from TVmaze, not the TVDB mounts. A fresh gateway carries no
    // cooldown from the 503.
    mocks.tvmaze.reset().await;
    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb()], "eng", true, false)
        .await
        .unwrap();
    assert!(result.by_ref_index.contains_key(&0));
}

#[tokio::test]
async fn tvmaze_lookup_falls_back_to_imdb() {
    let mocks = Mocks::start().await;
    mount_tvmaze_invented_show(&mocks.tvmaze, "imdb", "tt9200001").await;

    let aliases = mocks
        .gateway(SeriesSource::Tvdb)
        .tvmaze_aliases(None, Some("tt9200001"))
        .await
        .unwrap();

    assert_eq!(aliases.len(), 2);
    mocks.tvmaze.verify().await;
}

#[tokio::test]
async fn tvmaze_aliases_merge_without_duplicates() {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    mount_tvmaze_invented_show(&mocks.tvmaze, "thetvdb", "920001").await;

    let mut result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(&[by_tvdb()], "eng", true, false)
        .await
        .unwrap();
    let series = result.by_ref_index.remove(&0).expect("series found");

    let count = |name: &str, language: &str| {
        series
            .tagged_aliases
            .iter()
            .filter(|alias| alias.name == name && alias.language == language)
            .count()
    };
    assert_eq!(count("Выдуманное шоу", "rus"), 1);
    assert_eq!(count("Вигадане шоу", "ukr"), 1);
    // The TVmaze path really ran (TVDB alone already carries both names).
    mocks.tvmaze.verify().await;
}
