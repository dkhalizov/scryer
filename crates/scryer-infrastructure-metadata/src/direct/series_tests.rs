use scryer_application::{MetadataGateway, SeriesTitleRef, TitleExternalRef};
use scryer_domain::ExternalId;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, ResponseTemplate};

use crate::direct::test_support::{Mocks, fixture, mount_tvdb_invented_show};
use crate::direct::{DirectId, SeriesSource};

const SHOW_SMG: i64 = 2199024175553;

#[tokio::test]
async fn series_ref_by_imdb_uses_tvdb_remoteid() {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt9200001"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("tvdb/remoteid_tt9200001.json")),
        )
        .expect(1)
        .mount(&mocks.tvdb)
        .await;

    let target = mocks
        .gateway(SeriesSource::Tvdb)
        .resolve_series_ref(&SeriesTitleRef {
            imdb_id: Some("tt9200001".to_string()),
            ..Default::default()
        })
        .await
        .unwrap()
        .expect("resolved");

    assert_eq!(target.id, DirectId::TvdbSeries(920001));
    assert_eq!(target.redirected_from, None);
    assert!(!target.pinned);
    mocks.tvdb.verify().await;
}

#[tokio::test]
async fn series_ref_with_foreign_smg_id_redirects() {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(
            &[SeriesTitleRef {
                smg_id: Some(4242),
                tvdb_id: Some(920001),
                ..Default::default()
            }],
            "eng",
            false,
            false,
        )
        .await
        .unwrap();

    assert_eq!(result.redirects, [(4242, SHOW_SMG)]);
    assert_eq!(result.by_ref_index[&0].smg_id, Some(SHOW_SMG));
}

#[tokio::test]
async fn series_pinned_404_reresolves_from_tvdb_ref() {
    let mocks = Mocks::start().await;
    mount_tvdb_invented_show(&mocks.tvdb).await;
    let moved = DirectId::TvdbSeries(920002).encode();
    assert_eq!(moved, 2199024175554);

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(
            &[SeriesTitleRef {
                smg_id: Some(moved),
                tvdb_id: Some(920001),
                ..Default::default()
            }],
            "eng",
            false,
            false,
        )
        .await
        .unwrap();

    assert_eq!(result.redirects, [(moved, SHOW_SMG)]);
    assert_eq!(result.by_ref_index[&0].smg_id, Some(SHOW_SMG));
    assert!(result.missing_ref_indexes.is_empty());
}

#[tokio::test]
async fn resolve_titles_series_with_tvdb_id() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tvdb);
    let refs = [TitleExternalRef {
        smg_id: None,
        external_ids: vec![ExternalId::with_kind("tvdb", "series", "920001")],
    }];

    let series = gateway
        .resolve_titles(&refs, "series", false)
        .await
        .unwrap();
    assert!(series[0].resolved);
    assert_eq!(series[0].smg_id, Some(SHOW_SMG));
    assert_eq!(series[0].primary_source, "tvdb");

    let anime = gateway.resolve_titles(&refs, "anime", false).await.unwrap();
    assert!(anime[0].resolved);
    assert_eq!(anime[0].kind, "series");
    assert_eq!(anime[0].smg_id, Some(SHOW_SMG));
}

#[tokio::test]
async fn series_ref_with_own_smg_id_fetches_without_lookup() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/search/remoteid/"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .expect(0)
        .mount(&mocks.tvdb)
        .await;
    mount_tvdb_invented_show(&mocks.tvdb).await;

    let result = mocks
        .gateway(SeriesSource::Tvdb)
        .get_series_titles(
            &[SeriesTitleRef {
                smg_id: Some(SHOW_SMG),
                ..Default::default()
            }],
            "eng",
            false,
            false,
        )
        .await
        .unwrap();

    assert_eq!(result.by_ref_index[&0].smg_id, Some(SHOW_SMG));
    assert_eq!(result.by_ref_index[&0].tvdb_id, 920001);
    assert!(result.redirects.is_empty());
    mocks.tvdb.verify().await;
}
