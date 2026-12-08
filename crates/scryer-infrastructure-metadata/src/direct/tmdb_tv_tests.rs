use scryer_application::{MetadataGateway, SeriesTitleRef, TitleExternalRef};
use scryer_domain::{ExternalId, TaggedAlias};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::tmdb_tv_status;
use crate::direct::http::Fetched;
use crate::direct::test_support::{Mocks, fixture, mount_tvdb_invented_show, mount_tvdb_login};
use crate::direct::{DirectId, SeriesSource};

const SHOW_SMG: i64 = 2199024175553;
const LOCAL_SHOW_SMG: i64 = 3298535813330;

async fn mount_json(server: &MockServer, route: &str, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn mount_fixture(server: &MockServer, route: &str, name: &str) {
    mount_json(server, route, fixture(&format!("tmdb/{name}.json"))).await;
}

/// `/find/920001?external_source=tvdb_id` -> 930001, and the show itself.
async fn mount_invented_show_on_tmdb(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/find/920001"))
        .and(query_param("external_source", "tvdb_id"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tmdb/find_tvdb_920001.json")),
        )
        .mount(server)
        .await;
    mount_fixture(server, "/tv/930001", "tv_930001").await;
}

#[test]
fn tmdb_tv_status_mapping() {
    for (tmdb, expected) in [
        ("Returning Series", "Continuing"),
        ("Ended", "Ended"),
        ("Canceled", "Ended"),
        ("In Production", "Upcoming"),
        ("Planned", "Upcoming"),
        ("Pilot", "Pilot"),
    ] {
        assert_eq!(tmdb_tv_status(tmdb), expected, "{tmdb}");
    }
}

#[tokio::test]
async fn tmdb_tv_one_call_per_season() {
    let mocks = Mocks::start().await;
    mount_fixture(&mocks.tmdb, "/tv/930001", "tv_930001").await;
    for season in [0, 1] {
        Mock::given(method("GET"))
            .and(path(format!("/tv/930001/season/{season}")))
            .and(query_param("language", "en-US"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(fixture(&format!("tmdb/tv_930001_season_{season}.json"))),
            )
            .expect(1)
            .mount(&mocks.tmdb)
            .await;
    }

    let Fetched::Found(show) = mocks
        .gateway(SeriesSource::Tmdb)
        .fetch_tmdb_series(930001, "eng", true)
        .await
        .unwrap()
    else {
        panic!("show not found");
    };

    mocks.tmdb.verify().await;
    assert_eq!(show.tvdb_id, 920001);
    assert_eq!(show.tmdb_id, Some(930001));
    assert_eq!(show.primary_source, "tmdb");
    assert_eq!(show.content_status, "Continuing");
    assert_eq!(show.network, "Invented Network");
    assert_eq!(show.runtime_minutes, 42);
    assert_eq!(show.year, Some(2024));
    assert_eq!(show.first_aired, "2024-01-10");
    assert_eq!(show.original_language.as_deref(), Some("eng"));
    assert!(show.episode_orders.is_empty());
    assert_eq!(
        show.seasons
            .iter()
            .map(|season| (season.number, season.tmdb_id, season.tvdb_id))
            .collect::<Vec<_>>(),
        [(0, Some(931000), 0), (1, Some(931001), 0)]
    );
    let episodes = show
        .episodes
        .iter()
        .map(|episode| {
            (
                episode.season_number,
                episode.episode_number,
                episode.tvdb_id,
                episode.tmdb_id,
                episode.aired.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        episodes,
        [
            (0, 1, 0, Some(932000), "2024-01-03"),
            (1, 1, 0, Some(932001), "2024-01-10"),
            (1, 2, 0, Some(932002), ""),
        ]
    );
    assert_eq!(
        show.episodes[1].image_url,
        "https://image.tmdb.org/t/p/original/inv-still-1.jpg"
    );
    assert!(
        show.external_ids
            .contains(&ExternalId::with_kind("imdb", "series", "tt9200001"))
    );
}

#[tokio::test]
async fn tmdb_tv_aliases_tag_ru_and_ua() {
    let mocks = Mocks::start().await;
    mount_fixture(&mocks.tmdb, "/tv/930001", "tv_930001").await;

    let Fetched::Found(show) = mocks
        .gateway(SeriesSource::Tmdb)
        .fetch_tmdb_series(930001, "eng", false)
        .await
        .unwrap()
    else {
        panic!("show not found");
    };

    let alias = |name: &str, language: &str, country: &str| TaggedAlias {
        name: name.to_string(),
        language: language.to_string(),
        country: Some(country.to_string()),
    };
    for expected in [
        alias("Выдуманное шоу", "rus", "RU"),
        alias("Вигадане шоу", "ukr", "UA"),
        alias("Invented Show: Redux", "", "US"),
    ] {
        assert!(
            show.tagged_aliases.contains(&expected),
            "{expected:?} in {:?}",
            show.tagged_aliases
        );
    }
    assert_eq!(
        show.tagged_aliases
            .iter()
            .filter(|alias| alias.name == "Выдуманное шоу")
            .count(),
        1
    );
    assert!(
        show.tagged_aliases
            .iter()
            .all(|alias| !alias.name.is_empty())
    );
    assert!(show.episodes.is_empty());
}

#[tokio::test]
async fn tmdb_tv_season_500_is_err() {
    let mocks = Mocks::start().await;
    mount_fixture(&mocks.tmdb, "/tv/930002", "tv_930002").await;
    Mock::given(method("GET"))
        .and(path("/tv/930002/season/1"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&mocks.tmdb)
        .await;

    let result = mocks
        .gateway(SeriesSource::Tmdb)
        .get_series_titles(
            &[SeriesTitleRef {
                smg_id: Some(LOCAL_SHOW_SMG),
                ..Default::default()
            }],
            "eng",
            true,
            false,
        )
        .await;

    assert!(result.is_err(), "{result:?}");
}

#[tokio::test]
async fn tmdb_only_show_gets_tag3() {
    let mocks = Mocks::start().await;
    mount_fixture(
        &mocks.tmdb,
        "/tv/930002/external_ids",
        "tv_930002_external_ids",
    )
    .await;
    mount_fixture(&mocks.tmdb, "/tv/930002", "tv_930002").await;
    mount_fixture(&mocks.tmdb, "/tv/930002/season/1", "tv_930002_season_1").await;
    mount_tvdb_login(&mocks.tvdb, "test-tvdb-token").await;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/930002"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "status": "success", "data": [] })),
        )
        .expect(1)
        .mount(&mocks.tvdb)
        .await;

    let mut result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(
            &[SeriesTitleRef {
                tmdb_id: Some(930002),
                ..Default::default()
            }],
            "eng",
            true,
            false,
        )
        .await
        .unwrap();

    mocks.tvdb.verify().await;
    let show = result.by_ref_index.remove(&0).expect("show found");
    assert_eq!(show.smg_id, Some(LOCAL_SHOW_SMG));
    assert_eq!(show.tvdb_id, 0);
    assert_eq!(show.primary_source, "tmdb");
    assert_eq!(show.name, "Invented Local Show");
    assert_eq!(show.content_status, "Ended");
    assert!(!show.episodes.is_empty());
    assert!(
        show.episodes
            .iter()
            .all(|episode| episode.tvdb_id == 0 && episode.tmdb_id.is_some())
    );
    assert!(result.redirects.is_empty());
}

/// `/search/remoteid/{tmdb_id}` answers series 920001, whose remote ids list TMDB 930001.
async fn mount_remoteid_hit(server: &MockServer, tmdb_id: i64) {
    mount_tvdb_invented_show(server).await;
    mount_json(
        server,
        &format!("/search/remoteid/{tmdb_id}"),
        fixture("tvdb/remoteid_tt9200001.json"),
    )
    .await;
}

#[tokio::test]
async fn tmdb_remoteid_hit_for_another_source_stays_tag3() {
    let mocks = Mocks::start().await;
    mount_fixture(
        &mocks.tmdb,
        "/tv/930002/external_ids",
        "tv_930002_external_ids",
    )
    .await;
    mount_remoteid_hit(&mocks.tvdb, 930002).await;

    let target = mocks
        .gateway(SeriesSource::Tvdb)
        .series_target_from_tmdb(930002)
        .await
        .unwrap()
        .expect("tmdb show found");

    assert_eq!(target.id, DirectId::TmdbSeries(930002));
}

#[tokio::test]
async fn tmdb_remoteid_hit_with_matching_tmdb_id_is_tag2() {
    let mocks = Mocks::start().await;
    mount_json(
        &mocks.tmdb,
        "/tv/930001/external_ids",
        json!({ "id": 930001, "tvdb_id": null }),
    )
    .await;
    mount_remoteid_hit(&mocks.tvdb, 930001).await;

    let target = mocks
        .gateway(SeriesSource::Tvdb)
        .series_target_from_tmdb(930001)
        .await
        .unwrap()
        .expect("tmdb show found");

    assert_eq!(target.id, DirectId::TvdbSeries(920001));
}

#[tokio::test]
async fn tag2_id_is_the_same_in_tmdb_mode() {
    let mocks = Mocks::start().await;
    mount_invented_show_on_tmdb(&mocks.tmdb).await;

    let mut result = mocks
        .gateway(SeriesSource::Tmdb)
        .get_series_titles(
            &[SeriesTitleRef {
                tvdb_id: Some(920001),
                ..Default::default()
            }],
            "eng",
            false,
            false,
        )
        .await
        .unwrap();

    let show = result.by_ref_index.remove(&0).expect("show found");
    assert_eq!(show.smg_id, Some(SHOW_SMG));
    assert_eq!(show.smg_id, Some(DirectId::TvdbSeries(920001).encode()));
    assert_eq!(show.tvdb_id, 920001);
    assert_eq!(show.tmdb_id, Some(930001));
    assert_eq!(show.primary_source, "tmdb");
    assert!(mocks.tvdb.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn tmdb_mode_tmdb_ref_with_tvdb_mapping_is_tag2() {
    let mocks = Mocks::start().await;
    mount_fixture(
        &mocks.tmdb,
        "/tv/930001/external_ids",
        "tv_930001_external_ids",
    )
    .await;
    mount_invented_show_on_tmdb(&mocks.tmdb).await;

    let mut result = mocks
        .gateway(SeriesSource::Tmdb)
        .get_series_titles(
            &[SeriesTitleRef {
                tmdb_id: Some(930001),
                ..Default::default()
            }],
            "eng",
            false,
            false,
        )
        .await
        .unwrap();

    let show = result.by_ref_index.remove(&0).expect("show found");
    assert_eq!(show.smg_id, Some(SHOW_SMG));
    assert_eq!(show.tvdb_id, 920001);
}

#[tokio::test]
async fn tag3_that_gained_tvdb_id_redirects_to_tag2() {
    let mocks = Mocks::start().await;
    let mut gained = fixture("tmdb/tv_930002_external_ids.json");
    gained["tvdb_id"] = json!(920001);
    mount_json(&mocks.tmdb, "/tv/930002/external_ids", gained).await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let mut result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(
            &[SeriesTitleRef {
                smg_id: Some(LOCAL_SHOW_SMG),
                ..Default::default()
            }],
            "eng",
            false,
            false,
        )
        .await
        .unwrap();

    assert_eq!(result.redirects, [(LOCAL_SHOW_SMG, SHOW_SMG)]);
    let show = result.by_ref_index.remove(&0).expect("show found");
    assert_eq!(show.smg_id, Some(SHOW_SMG));
    assert_eq!(show.tvdb_id, 920001);
    assert_eq!(show.primary_source, "tvdb");
    assert!(result.missing_ref_indexes.is_empty());
}

#[tokio::test]
async fn resolve_titles_series_tmdb_only() {
    let mocks = Mocks::start().await;
    mount_fixture(
        &mocks.tmdb,
        "/tv/930002/external_ids",
        "tv_930002_external_ids",
    )
    .await;
    let refs = [TitleExternalRef {
        smg_id: None,
        external_ids: vec![ExternalId::with_kind("tmdb", "series", "930002")],
    }];

    let resolutions = mocks
        .gateway(SeriesSource::Tmdb)
        .resolve_titles(&refs, "series", false)
        .await
        .unwrap();

    assert!(resolutions[0].resolved, "{resolutions:?}");
    assert_eq!(resolutions[0].smg_id, Some(LOCAL_SHOW_SMG));
    assert_eq!(resolutions[0].primary_source, "tmdb");
}
