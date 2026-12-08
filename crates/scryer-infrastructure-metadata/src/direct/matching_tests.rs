use scryer_application::MetadataSearchItem;
use scryer_domain::ExternalId;

use super::{Candidate, MatchKind, external_id_match, rank_for_auto_match};
use crate::direct::DirectId;

fn candidate(tmdb_id: i64, name: &str, year: i32) -> Candidate {
    Candidate {
        id: DirectId::TmdbMovie(tmdb_id),
        name: name.to_string(),
        other_names: vec![],
        year: Some(year),
        popularity: 1.0,
        primary_source: "tmdb",
        tvdb_id: None,
        external_ids: vec![ExternalId::with_kind("tmdb", "movie", tmdb_id.to_string())],
    }
}

fn signals(item: &MetadataSearchItem) -> Vec<&str> {
    item.auto_match_signals.iter().map(String::as_str).collect()
}

#[test]
fn auto_match_truth_table() {
    let picture = |year| candidate(910001, "Invented Picture", year);
    let picture_again = |year| candidate(910003, "Invented Picture", year);
    let mut aliased = picture(2001);
    aliased.other_names = vec!["Выдуманный фильм".to_string()];
    let mut eleven = (0..10)
        .map(|index| {
            candidate(
                910010 + index,
                &format!("Unrelated Invention {index}"),
                2001,
            )
        })
        .collect::<Vec<_>>();
    eleven.push(picture(2001));

    type Row = (
        &'static str,
        Option<i32>,
        MatchKind,
        Vec<Candidate>,
        Option<Vec<&'static str>>,
    );
    let rows: Vec<Row> = vec![
        (
            "Invented Picture",
            Some(2001),
            MatchKind::Movie,
            vec![picture(2001)],
            Some(vec!["exact_title", "year"]),
        ),
        (
            "Invented Picture",
            Some(2002),
            MatchKind::Movie,
            vec![picture(2001)],
            Some(vec!["exact_title", "year_pm1"]),
        ),
        (
            "Invented Picture",
            Some(2002),
            MatchKind::Movie,
            vec![picture(2001), picture_again(1987)],
            None,
        ),
        (
            "Invented Picture",
            Some(2002),
            MatchKind::Series,
            vec![picture(2001)],
            None,
        ),
        (
            "Invented Picture",
            None,
            MatchKind::Movie,
            vec![picture(2001)],
            Some(vec!["exact_title", "unique_name"]),
        ),
        (
            "Invented Picture",
            None,
            MatchKind::Movie,
            vec![picture(2001), picture_again(1987)],
            None,
        ),
        (
            "Выдуманный фильм",
            Some(2001),
            MatchKind::Movie,
            vec![aliased],
            Some(vec!["alias_title", "year"]),
        ),
        (
            "Invented Pictures",
            Some(2001),
            MatchKind::Movie,
            vec![picture(2001)],
            None,
        ),
        (
            "Invented Picture",
            Some(2001),
            MatchKind::Movie,
            eleven,
            None,
        ),
    ];

    for (row, (query, year, kind, candidates, expected)) in rows.into_iter().enumerate() {
        let results = rank_for_auto_match(query, year, kind, candidates);
        let first = &results[0];
        match expected {
            Some(expected) => {
                assert!(first.auto_match_safe, "row {}: {first:?}", row + 1);
                assert_eq!(signals(first), expected, "row {}", row + 1);
            }
            None => assert!(
                results.iter().all(|item| !item.auto_match_safe),
                "row {}: {results:?}",
                row + 1
            ),
        }
    }
}

fn popular(tmdb_id: i64, name: &str, year: i32, popularity: f64) -> Candidate {
    Candidate {
        popularity,
        ..candidate(tmdb_id, name, year)
    }
}

fn safe_ids(results: &[MetadataSearchItem]) -> Vec<Option<i64>> {
    results
        .iter()
        .filter(|item| item.auto_match_safe)
        .map(|item| item.smg_id)
        .collect()
}

// fork (P77): two entries with the folder's name and year; the popular one is the film.
#[test]
fn same_name_same_year_twins_pick_the_more_popular() {
    let results = rank_for_auto_match(
        "The Foundry",
        Some(2024),
        MatchKind::Movie,
        vec![
            popular(930102, "The Foundry", 2024, 0.6),
            popular(930101, "The Foundry", 2024, 35.0),
        ],
    );

    assert_eq!(
        safe_ids(&results),
        [Some(DirectId::TmdbMovie(930101).encode())]
    );
    assert_eq!(
        results[0].smg_id,
        Some(DirectId::TmdbMovie(930101).encode())
    );
    assert_eq!(signals(&results[0]), ["exact_title", "year", "popularity"]);
}

// fork (P77): the exact name+year hit wins from rank two, beside an obscure same-year namesake.
#[test]
fn exact_name_year_wins_from_rank_two() {
    let results = rank_for_auto_match(
        "Tap",
        Some(2017),
        MatchKind::Movie,
        vec![
            popular(930201, "Tap Tap", 2015, 20.0),
            popular(930202, "Tap", 2017, 9.0),
            popular(930203, "Tap", 2017, 0.3),
        ],
    );

    assert_eq!(
        safe_ids(&results),
        [Some(DirectId::TmdbMovie(930202).encode())]
    );
    assert_eq!(
        results[0].smg_id,
        Some(DirectId::TmdbMovie(930202).encode())
    );
}

// fork (P77): an exact title with the year beats a same-year hit that only shares the original title.
#[test]
fn exact_title_beats_alias_with_same_year() {
    let mut translated = popular(930302, "A Beacon Elsewhere", 2019, 50.0);
    translated.other_names = vec!["The Beacon".to_string()];

    let results = rank_for_auto_match(
        "The Beacon",
        Some(2019),
        MatchKind::Movie,
        vec![popular(930301, "The Beacon", 2019, 30.0), translated],
    );

    assert_eq!(
        safe_ids(&results),
        [Some(DirectId::TmdbMovie(930301).encode())]
    );
    assert_eq!(
        results[0].smg_id,
        Some(DirectId::TmdbMovie(930301).encode())
    );
}

// fork (P77): without popularity (TVDB search) the provider's order breaks the tie.
#[test]
fn equal_popularity_ties_keep_provider_order() {
    let results = rank_for_auto_match(
        "The Foundry",
        Some(2024),
        MatchKind::Movie,
        vec![
            popular(930102, "The Foundry", 2024, 0.0),
            popular(930101, "The Foundry", 2024, 0.0),
        ],
    );

    assert_eq!(
        safe_ids(&results),
        [Some(DirectId::TmdbMovie(930102).encode())]
    );
}

// fork (P77): a yearless series folder whose name several series share takes the most popular.
#[test]
fn yearless_series_with_shared_name_takes_the_most_popular() {
    let show = |tvdb_id: i64, year: i32, popularity: f64| Candidate {
        id: DirectId::TvdbSeries(tvdb_id),
        name: "Quarry".to_string(),
        other_names: vec![],
        year: Some(year),
        popularity,
        primary_source: "tvdb",
        tvdb_id: Some(tvdb_id),
        external_ids: vec![],
    };

    let results = rank_for_auto_match(
        "Quarry",
        None,
        MatchKind::Series,
        vec![show(940002, 2009, 40.0), show(940001, 2020, 900.0)],
    );

    assert_eq!(results[0].tvdb_id, "940001");
    assert!(results[0].auto_match_safe);
    assert_eq!(
        signals(&results[0]),
        ["exact_title", "best_name", "popularity"]
    );
    assert!(!results[1].auto_match_safe);
}

#[test]
fn safe_candidate_sorts_first() {
    let mut popular = candidate(910002, "Invented Picture Two", 2001);
    popular.popularity = 90.0;
    let mut quiet = candidate(910001, "Invented Picture", 2001);
    quiet.popularity = 3.0;

    let results = rank_for_auto_match(
        "Invented Picture",
        Some(2001),
        MatchKind::Movie,
        vec![popular, quiet],
    );

    assert!(results[0].auto_match_safe);
    assert_eq!(
        results[0].smg_id,
        Some(DirectId::TmdbMovie(910001).encode())
    );
    assert!(!results[1].auto_match_safe);
}

#[test]
fn unsafe_candidates_keep_popularity_order() {
    let mut low = candidate(910003, "Invented Picture", 1987);
    low.popularity = 5.0;
    let mut high = candidate(910001, "Invented Picture", 2001);
    high.popularity = 50.0;

    let results = rank_for_auto_match("Invented Picture", None, MatchKind::Movie, vec![low, high]);

    let ids = results.iter().map(|item| item.smg_id).collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            Some(DirectId::TmdbMovie(910001).encode()),
            Some(DirectId::TmdbMovie(910003).encode())
        ]
    );
}

#[test]
fn items_carry_identity_and_tag2_tvdb_id() {
    let show = Candidate {
        id: DirectId::TvdbSeries(920001),
        name: "Invented Show".to_string(),
        other_names: vec![],
        year: Some(2024),
        popularity: 1.0,
        primary_source: "tvdb",
        tvdb_id: Some(920001),
        external_ids: vec![ExternalId::with_kind("tvdb", "series", "920001")],
    };

    let results = rank_for_auto_match("Invented Show", Some(2024), MatchKind::Series, vec![show]);

    let item = &results[0];
    assert_eq!(item.tvdb_id, "920001");
    assert_eq!(item.smg_id, Some(2199024175553));
    assert_eq!(item.primary_source.as_deref(), Some("tvdb"));
    assert!(
        item.external_ids
            .contains(&ExternalId::with_kind("smg", "title", "2199024175553"))
    );
}

#[test]
fn external_id_match_is_safe_with_source_signal() {
    let item = external_id_match(
        DirectId::TmdbMovie(910001),
        "Invented Picture".to_string(),
        Some(2001),
        "imdb",
        "tmdb",
        None,
        vec![],
    );

    assert!(item.auto_match_safe);
    assert_eq!(signals(&item), ["external_id:imdb"]);
    assert_eq!(item.smg_id, Some(1099512537777));
    assert_eq!(item.tvdb_id, "");
}
