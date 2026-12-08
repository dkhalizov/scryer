use std::time::Duration;

use scryer_application::{MetadataGateway, MovieTitleRef, TitleExternalRef};
use scryer_domain::{ExternalId, TaggedAlias};
use wiremock::matchers::{header, method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::direct::SeriesSource;
use crate::direct::test_support::{Mocks, fixture};

const PICTURE_SMG: i64 = 1099512537777;

fn by_tmdb(tmdb_id: i64) -> MovieTitleRef {
    MovieTitleRef {
        tmdb_id: Some(tmdb_id),
        ..Default::default()
    }
}

async fn mount_movie(server: &MockServer, tmdb_id: i64, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("/movie/{tmdb_id}")))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn mount_invented_picture(server: &MockServer) {
    mount_movie(
        server,
        910001,
        ResponseTemplate::new(200).set_body_json(fixture("tmdb/movie_910001.json")),
    )
    .await;
}

/// Counts every `/find/...` request; tests that must not look up call `verify`.
async fn mount_find_never_called(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path_regex("^/find/"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tmdb/find_imdb_tt9100001.json")),
        )
        .expect(0)
        .mount(server)
        .await;
}

fn has_id(ids: &[ExternalId], source: &str, kind: &str, value: &str) -> bool {
    ids.contains(&ExternalId::with_kind(source, kind, value))
}

#[tokio::test]
async fn tmdb_sends_bearer_token_and_never_puts_it_in_url() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/910001"))
        .and(header("authorization", "Bearer test-tmdb-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("tmdb/movie_910001.json")))
        .mount(&mocks.tmdb)
        .await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles(&[by_tmdb(910001)], "eng")
        .await
        .unwrap();

    assert_eq!(result.by_ref_index[&0].name, "Invented Picture");
    let requests = mocks.tmdb.received_requests().await.unwrap();
    assert!(!requests.is_empty());
    for request in requests {
        let url = request.url.as_str();
        assert!(!url.contains("test-tmdb-token"), "{url}");
        assert!(!url.contains("api_key"), "{url}");
    }
}

#[tokio::test]
async fn movie_maps_invented_picture_fixture() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/910001"))
        .and(query_param("language", "en-US"))
        .and(query_param(
            "append_to_response",
            "alternative_titles,translations,release_dates,external_ids,credits",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("tmdb/movie_910001.json")))
        .mount(&mocks.tmdb)
        .await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles_for_release_market(&[by_tmdb(910001)], "eng", "us")
        .await
        .unwrap();

    let movie = &result.by_ref_index[&0];
    assert_eq!(movie.smg_id, Some(PICTURE_SMG));
    assert_eq!(movie.tmdb_id, Some(910001));
    assert_eq!(movie.tvdb_id, None);
    assert_eq!(movie.imdb_id, "tt9100001");
    assert_eq!(movie.primary_source, "tmdb");
    assert_eq!(movie.name, "Invented Picture");
    assert_eq!(movie.year, Some(2001));
    assert_eq!(movie.content_status, "Released");
    assert_eq!(movie.original_language.as_deref(), Some("eng"));
    assert_eq!(movie.runtime_minutes, 104);
    assert_eq!(movie.studio, "Invented Studio");
    assert_eq!(movie.genres, ["Drama", "Mystery"]);
    assert_eq!(
        movie.poster_url,
        "https://image.tmdb.org/t/p/original/inv-poster.jpg"
    );
    assert_eq!(
        movie.background_url.as_deref(),
        Some("https://image.tmdb.org/t/p/original/inv-back.jpg")
    );
    assert_eq!(movie.tmdb_release_date.as_deref(), Some("2001-03-09"));
    assert!(has_id(&movie.external_ids, "smg", "title", "1099512537777"));
    assert!(has_id(&movie.external_ids, "tmdb", "movie", "910001"));
    assert!(has_id(&movie.external_ids, "imdb", "movie", "tt9100001"));

    assert_eq!(movie.ratings.rating, Some(7.2));
    assert_eq!(movie.ratings.external_ratings[0].source, "tmdb");
    assert_eq!(movie.ratings.external_ratings[0].normalized, 7.2);
    assert_eq!(movie.tmdb_vote_count, Some(840));

    let us = movie
        .content_ratings
        .iter()
        .find(|rating| rating.country == "US")
        .unwrap();
    assert_eq!(us.certifications.len(), 1);
    assert_eq!(us.certifications[0].value, "PG-13");
    assert_eq!(us.certifications[0].source, "tmdb");
    assert_eq!(us.certifications[0].release_type, Some(3));
    assert!(
        movie
            .content_ratings
            .iter()
            .all(|rating| rating.country != "FR")
    );

    let kinds = movie
        .credits
        .iter()
        .map(|credit| (credit.kind.as_str(), credit.person_name.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            ("actor", "Invented Lead"),
            ("actor", "Invented Support"),
            ("director", "Invented Director"),
            ("writer", "Invented Writer"),
        ]
    );
    assert_eq!(movie.credits[0].character_name, "Invented Hero");
    assert_eq!(movie.credits[0].person_source, "tmdb");
    assert_eq!(movie.credits[0].person_external_id, "960001");
}

#[tokio::test]
async fn movie_with_nulls_still_maps() {
    let mocks = Mocks::start().await;
    mount_movie(
        &mocks.tmdb,
        910002,
        ResponseTemplate::new(200).set_body_json(fixture("tmdb/movie_910002.json")),
    )
    .await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles(&[by_tmdb(910002)], "eng")
        .await
        .unwrap();

    let movie = &result.by_ref_index[&0];
    assert_eq!(movie.name, "Invented Picture Two");
    assert_eq!(movie.imdb_id, "");
    assert_eq!(movie.year, None);
    assert_eq!(movie.tmdb_release_date, None);
    assert_eq!(movie.poster_url, "");
    assert_eq!(movie.background_url, None);
    assert!(movie.ratings.external_ratings.is_empty());
    assert!(movie.movie_release_dates.as_ref().unwrap().fetched);
}

#[tokio::test]
async fn movie_release_dates_echo_market_upper_case() {
    let mocks = Mocks::start().await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles_for_release_market(&[by_tmdb(910001)], "eng", "us")
        .await
        .unwrap();

    let dates = result.by_ref_index[&0].movie_release_dates.clone().unwrap();
    assert_eq!(dates.market, "US");
    assert_eq!(dates.theatrical_dates, ["2001-03-09"]);
}

#[tokio::test]
async fn movie_404_is_missing_not_error() {
    let mocks = Mocks::start().await;
    mount_movie(&mocks.tmdb, 910001, ResponseTemplate::new(404)).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles(&[by_tmdb(910001)], "eng")
        .await
        .unwrap();

    assert_eq!(result.missing_ref_indexes, [0]);
    assert!(result.by_ref_index.is_empty());
}

#[tokio::test]
async fn movie_500_fails_whole_batch() {
    let mocks = Mocks::start().await;
    mount_invented_picture(&mocks.tmdb).await;
    mount_movie(&mocks.tmdb, 910002, ResponseTemplate::new(500)).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles(&[by_tmdb(910001), by_tmdb(910002)], "eng")
        .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn movie_429_is_err_not_missing() {
    let mocks = Mocks::start().await;
    mount_movie(
        &mocks.tmdb,
        910001,
        ResponseTemplate::new(429).insert_header("Retry-After", "1"),
    )
    .await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway.get_movie_titles(&[by_tmdb(910001)], "eng").await;

    assert!(result.is_err());
}

#[tokio::test]
async fn movie_timeout_is_err() {
    let mocks = Mocks::start().await;
    mount_movie(
        &mocks.tmdb,
        910001,
        ResponseTemplate::new(200)
            .set_body_json(fixture("tmdb/movie_910001.json"))
            .set_delay(Duration::from_secs(2)),
    )
    .await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway.get_movie_titles(&[by_tmdb(910001)], "eng").await;

    assert!(result.is_err());
}

#[tokio::test]
async fn movie_by_imdb_resolves_through_find() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path("/find/tt9100001"))
        .and(query_param("external_source", "imdb_id"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tmdb/find_imdb_tt9100001.json")),
        )
        .mount(&mocks.tmdb)
        .await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let reference = MovieTitleRef {
        imdb_id: Some("tt9100001".into()),
        ..Default::default()
    };

    let result = gateway.get_movie_titles(&[reference], "eng").await.unwrap();

    assert_eq!(result.by_ref_index[&0].smg_id, Some(PICTURE_SMG));
    assert_eq!(result.by_ref_index[&0].name, "Invented Picture");
}

#[tokio::test]
async fn movie_ref_with_foreign_smg_id_redirects() {
    let mocks = Mocks::start().await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let reference = MovieTitleRef {
        smg_id: Some(12345),
        tmdb_id: Some(910001),
        ..Default::default()
    };

    let result = gateway.get_movie_titles(&[reference], "eng").await.unwrap();

    assert_eq!(result.redirects, [(12345, PICTURE_SMG)]);
    assert_eq!(result.by_ref_index[&0].smg_id, Some(PICTURE_SMG));
}

#[tokio::test]
async fn conflicting_movie_ids_tmdb_wins() {
    let mocks = Mocks::start().await;
    mount_find_never_called(&mocks.tmdb).await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let reference = MovieTitleRef {
        tmdb_id: Some(910001),
        imdb_id: Some("tt9999999".into()),
        ..Default::default()
    };

    let result = gateway.get_movie_titles(&[reference], "eng").await.unwrap();

    assert_eq!(result.by_ref_index[&0].tmdb_id, Some(910001));
    mocks.tmdb.verify().await;
}

#[tokio::test]
async fn get_movie_titles_defaults_market_us() {
    let mocks = Mocks::start().await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles(&[by_tmdb(910001)], "eng")
        .await
        .unwrap();

    let dates = result.by_ref_index[&0].movie_release_dates.clone().unwrap();
    assert_eq!(dates.market, "US");
    assert_eq!(dates.digital_dates, ["2001-07-01"]);
}

#[tokio::test]
async fn movie_ref_with_own_smg_id_fetches_without_lookup() {
    let mocks = Mocks::start().await;
    mount_find_never_called(&mocks.tmdb).await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let reference = MovieTitleRef {
        smg_id: Some(PICTURE_SMG),
        ..Default::default()
    };

    let result = gateway.get_movie_titles(&[reference], "eng").await.unwrap();

    assert_eq!(result.by_ref_index[&0].smg_id, Some(PICTURE_SMG));
    assert!(result.redirects.is_empty());

    let resolutions = gateway
        .resolve_titles(
            &[TitleExternalRef {
                smg_id: Some(PICTURE_SMG),
                external_ids: vec![],
            }],
            "movie",
            true,
        )
        .await
        .unwrap();
    assert!(resolutions[0].resolved);
    assert_eq!(resolutions[0].smg_id, Some(PICTURE_SMG));
    assert_ne!(resolutions[0].reason, "no_supported_id");
    mocks.tmdb.verify().await;
}

#[tokio::test]
async fn resolve_movie_titles_returns_synthetic_id() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let resolutions = gateway
        .resolve_movie_titles(&[by_tmdb(910001)], false)
        .await
        .unwrap();

    assert!(resolutions[0].resolved);
    assert_eq!(resolutions[0].smg_id, Some(PICTURE_SMG));
    assert_eq!(resolutions[0].primary_source, "tmdb");
}

#[tokio::test]
async fn resolve_titles_movie_with_tmdb_id() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);
    let reference = TitleExternalRef {
        smg_id: None,
        external_ids: vec![
            ExternalId::with_kind("tmdb", "movie", "910001"),
            ExternalId::with_kind("plex", "movie", "x"),
        ],
    };

    let resolutions = gateway
        .resolve_titles(&[reference], "movie", true)
        .await
        .unwrap();

    assert!(resolutions[0].resolved);
    assert_eq!(resolutions[0].kind, "movie");
    assert!(has_id(
        &resolutions[0].external_ids,
        "smg",
        "title",
        "1099512537777"
    ));
}

#[tokio::test]
async fn movie_aliases_from_alternative_titles_and_translations() {
    let mocks = Mocks::start().await;
    mount_invented_picture(&mocks.tmdb).await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .get_movie_titles(&[by_tmdb(910001)], "eng")
        .await
        .unwrap();

    let movie = &result.by_ref_index[&0];
    let tagged = |name: &str, language: &str, country: &str| TaggedAlias {
        name: name.to_string(),
        language: language.to_string(),
        country: Some(country.to_string()),
    };
    let count = |alias: &TaggedAlias| {
        movie
            .tagged_aliases
            .iter()
            .filter(|known| *known == alias)
            .count()
    };
    assert_eq!(count(&tagged("Выдуманный фильм", "rus", "RU")), 1);
    assert_eq!(count(&tagged("Вигаданий фільм", "ukr", "UA")), 1);
    assert_eq!(count(&tagged("Invented Picture: Redux", "", "US")), 1);
    assert_eq!(movie.tagged_aliases.len(), 3, "{:?}", movie.tagged_aliases);
    assert!(
        movie
            .tagged_aliases
            .iter()
            .all(|alias| !alias.name.trim().is_empty())
    );
    assert_eq!(
        movie.aliases,
        [
            "Выдуманный фильм",
            "Вигаданий фільм",
            "Invented Picture: Redux"
        ]
    );
}
