use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use scryer_application::{
    AppError, DiscoveryContextSnapshotSubmitInput, DiscoveryPublicFeedInput, LibraryGraphAxis,
    LibraryGraphGatewayInput, MetadataGateway, MetadataSearchItem, MetadataSearchQuery,
    TitleExternalRef, TitleRecommendationsInput,
};
use scryer_domain::ExternalId;

use super::http::Fetched;
use super::test_support::Mocks;
use super::{
    DirectId, SeriesSource, Target, fill_missing_keys, movie_ref_from_external, run_batch,
    series_ref_from_external,
};

const A: DirectId = DirectId::TmdbMovie(910001);
const B: DirectId = DirectId::TmdbMovie(910002);

fn target(id: DirectId) -> Target {
    Target {
        id,
        redirected_from: None,
        pinned: false,
    }
}

fn pinned(id: DirectId) -> Target {
    Target {
        id,
        redirected_from: None,
        pinned: true,
    }
}

#[tokio::test]
async fn batch_fetches_each_id_once_for_duplicate_refs() {
    let fetches = &AtomicUsize::new(0);
    let targets = [A, A, B];

    let outcome = run_batch(
        3,
        move |index, _| Box::pin(async move { Ok(Some(target(targets[index]))) }),
        move |id| {
            Box::pin(async move {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(Fetched::Found(id.provider_id()))
            })
        },
    )
    .await
    .unwrap();

    assert_eq!(fetches.load(Ordering::SeqCst), 2);
    let mut indexes = outcome.by_ref_index.keys().copied().collect::<Vec<_>>();
    indexes.sort_unstable();
    assert_eq!(indexes, [0, 1, 2]);
    assert_eq!(outcome.by_ref_index[&1], 910001);
    assert_eq!(outcome.by_ref_index[&2], 910002);
}

#[tokio::test]
async fn batch_error_in_one_ref_fails_whole_batch() {
    let result = run_batch(
        2,
        |index, _| Box::pin(async move { Ok(Some(target([A, B][index]))) }),
        |id| {
            Box::pin(async move {
                if id == A {
                    Ok(Fetched::Found(1))
                } else {
                    Err(AppError::Repository("tmdb movie: 500".into()))
                }
            })
        },
    )
    .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn batch_not_found_is_missing_not_error() {
    let outcome = run_batch(
        1,
        |_, _| Box::pin(async { Ok(Some(target(A))) }),
        |_| Box::pin(async { Ok(Fetched::<i64>::NotFound) }),
    )
    .await
    .unwrap();

    assert_eq!(outcome.missing_ref_indexes, [0]);
    assert!(outcome.redirects.is_empty());
    assert!(outcome.by_ref_index.is_empty());
}

#[tokio::test]
async fn batch_unresolvable_ref_is_missing() {
    let fetches = &AtomicUsize::new(0);

    let outcome = run_batch(
        1,
        |_, _| Box::pin(async { Ok(None) }),
        move |id| {
            Box::pin(async move {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(Fetched::Found(id.provider_id()))
            })
        },
    )
    .await
    .unwrap();

    assert_eq!(outcome.missing_ref_indexes, [0]);
    assert_eq!(fetches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn batch_foreign_smg_id_emits_redirect() {
    let outcome = run_batch(
        1,
        |_, _| {
            Box::pin(async {
                Ok(Some(Target {
                    id: A,
                    redirected_from: Some(12345),
                    pinned: false,
                }))
            })
        },
        |id| Box::pin(async move { Ok(Fetched::Found(id.provider_id())) }),
    )
    .await
    .unwrap();

    assert_eq!(outcome.redirects, [(12345, 1099512537777)]);
    assert_eq!(outcome.by_ref_index[&0], 910001);
}

#[tokio::test]
async fn batch_pinned_404_re_resolves_and_redirects() {
    let outcome = run_batch(
        1,
        |_, ignore_smg| {
            Box::pin(async move { Ok(Some(if ignore_smg { target(B) } else { pinned(A) })) })
        },
        |id| {
            Box::pin(async move {
                Ok(if id == A {
                    Fetched::NotFound
                } else {
                    Fetched::Found(id.provider_id())
                })
            })
        },
    )
    .await
    .unwrap();

    assert_eq!(outcome.redirects, [(1099512537777, 1099512537778)]);
    assert_eq!(outcome.by_ref_index[&0], 910002);
    assert!(outcome.missing_ref_indexes.is_empty());
}

#[tokio::test]
async fn batch_pinned_404_without_other_ids_is_missing() {
    let outcome = run_batch(
        1,
        |_, ignore_smg| Box::pin(async move { Ok((!ignore_smg).then(|| pinned(A))) }),
        |_| Box::pin(async { Ok(Fetched::<i64>::NotFound) }),
    )
    .await
    .unwrap();

    assert_eq!(outcome.missing_ref_indexes, [0]);
    assert!(outcome.redirects.is_empty());
}

#[tokio::test]
async fn list_movie_targets_one_row_per_distinct_id() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let rows = gateway.list_movie_targets(&[7, 8, 9]).await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.movie_id).collect::<Vec<_>>(),
        [7, 8, 9]
    );
    assert!(rows.iter().all(|row| row.parents.is_empty()));

    assert_eq!(gateway.list_movie_targets(&[7, 7]).await.unwrap().len(), 1);
}

#[tokio::test]
async fn list_chart_items_is_err_never_empty() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let result = gateway
        .list_chart_items("tmdb", "tmdb.popular.movie", "global", 20, "eng")
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn discovery_answers_are_quiet_empties() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tmdb);

    let related = gateway
        .title_recommendations(&TitleRecommendationsInput::default())
        .await
        .unwrap();
    assert!(related.results.is_empty());
    assert!(related.groups.is_empty());

    let feed = gateway
        .discover_public_feed(&DiscoveryPublicFeedInput::default())
        .await
        .unwrap();
    assert!(feed.sections.is_empty());

    let snapshot = gateway
        .submit_discovery_context_snapshot(&DiscoveryContextSnapshotSubmitInput::default())
        .await
        .unwrap();
    assert_eq!(snapshot.status, "unsupported");
    assert_eq!(snapshot.retry_after_seconds, 86400);
    assert_eq!(snapshot.request_id, None);

    assert!(gateway.list_chart_catalog("eng").await.unwrap().is_empty());

    let graph_input = LibraryGraphGatewayInput {
        subjects: vec![],
        axis: LibraryGraphAxis::Semantic,
        neighbors_per_node: 5,
        min_cosine: 0.5,
    };
    assert!(gateway.library_graph(&graph_input).await.is_err());
    assert!(gateway.canonical_tag_vocabulary(None).await.is_err());
    assert!(!gateway.has_canonical_tag_vocabulary());
}

#[tokio::test]
async fn resolve_titles_unknown_sources_only_is_no_supported_id() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tvdb);
    let refs = [TitleExternalRef {
        smg_id: None,
        external_ids: vec![ExternalId::with_kind("plex", "movie", "abc")],
    }];

    let resolutions = gateway.resolve_titles(&refs, "movie", true).await.unwrap();

    assert_eq!(resolutions.len(), 1);
    assert!(!resolutions[0].resolved);
    assert_eq!(resolutions[0].reason, "no_supported_id");
    for server in [&mocks.tmdb, &mocks.tvdb, &mocks.tvmaze] {
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[test]
fn refs_from_external_respect_kind() {
    let reference = TitleExternalRef {
        smg_id: None,
        external_ids: vec![
            ExternalId::with_kind("tvdb", "movie", "950001"),
            ExternalId::new("tmdb", "930001"),
        ],
    };
    let series = series_ref_from_external(&reference);
    assert_eq!(series.tvdb_id, None);
    assert_eq!(series.tmdb_id, Some(930001));
    assert_eq!(movie_ref_from_external(&reference).tvdb_id, Some(950001));

    let negative = TitleExternalRef {
        smg_id: None,
        external_ids: vec![ExternalId::new("tmdb", "-5")],
    };
    assert_eq!(series_ref_from_external(&negative).tmdb_id, None);
    assert_eq!(movie_ref_from_external(&negative).tmdb_id, None);
}

#[tokio::test]
async fn metadata_bulk_empty_input_is_ok_without_calls() {
    let mocks = Mocks::start().await;
    let gateway = mocks.gateway(SeriesSource::Tvdb);

    let result = gateway.get_metadata_bulk(&[], &[], "eng").await.unwrap();

    assert!(result.movies.is_empty());
    assert!(result.series.is_empty());
    for server in [&mocks.tmdb, &mocks.tvdb, &mocks.tvmaze] {
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

fn query(text: &str) -> MetadataSearchQuery {
    MetadataSearchQuery {
        query: text.to_string(),
        type_hint: "movie".to_string(),
        year: None,
        imdb_id: None,
        tmdb_id: None,
        tvdb_id: None,
    }
}

#[test]
fn fill_missing_keys_answers_every_query() {
    let (q1, q2, q3) = (
        query("Invented Picture"),
        query("Invented Picture Two"),
        query("Invented Show"),
    );
    let item = MetadataSearchItem {
        tvdb_id: String::new(),
        smg_id: Some(1099512537778),
        primary_source: Some("tmdb".to_string()),
        external_ids: vec![],
        name: "Invented Picture Two".to_string(),
        year: None,
        auto_match_safe: true,
        auto_match_signals: vec!["exact_title".to_string()],
    };
    let answer = HashMap::from([(q2.clone(), vec![item])]);

    let filled = fill_missing_keys(&[q1.clone(), q2.clone(), q3.clone()], answer);

    assert_eq!(filled.len(), 3);
    assert!(filled[&q1].is_empty());
    assert!(filled[&q3].is_empty());
    assert_eq!(filled[&q2].len(), 1);
    assert_eq!(filled[&q2][0].name, "Invented Picture Two");
}
