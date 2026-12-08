use scryer_domain::MovieReleaseDates;

use super::{TmdbCountryReleases, bucket_release_dates};
use crate::direct::test_support::fixture;

fn invented_picture(market: &str) -> MovieReleaseDates {
    let results: Vec<TmdbCountryReleases> = serde_json::from_value(
        fixture("tmdb/movie_910001.json")["release_dates"]["results"].clone(),
    )
    .unwrap();
    bucket_release_dates(&results, market)
}

fn all_lists(dates: &MovieReleaseDates) -> Vec<&String> {
    [
        &dates.theatrical_dates,
        &dates.digital_dates,
        &dates.physical_dates,
        &dates.any_market_theatrical_dates,
        &dates.any_market_digital_dates,
        &dates.any_market_physical_dates,
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[test]
fn release_dates_bucket_market_types() {
    let dates = invented_picture("US");

    assert!(dates.fetched);
    assert_eq!(dates.market, "US");
    assert_eq!(dates.theatrical_dates, ["2001-03-09"]);
    assert_eq!(dates.digital_dates, ["2001-07-01"]);
    assert_eq!(dates.physical_dates, ["2001-08-15"]);
}

#[test]
fn release_dates_exclude_premiere_and_tv() {
    let dates = invented_picture("US");

    for excluded in ["2001-02-01", "2002-01-01"] {
        assert!(
            all_lists(&dates)
                .iter()
                .all(|date| date.as_str() != excluded),
            "{excluded} must be in no list: {dates:?}"
        );
    }
}

#[test]
fn release_dates_any_market_sorted_earliest_first() {
    let dates = invented_picture("US");

    assert_eq!(
        dates.any_market_theatrical_dates,
        ["2001-03-09", "2001-04-12"]
    );
    assert_eq!(dates.any_market_digital_dates, ["2001-07-01"]);
    assert_eq!(dates.any_market_physical_dates, ["2001-08-15"]);
}

#[test]
fn release_dates_unparseable_home_sets_unusable() {
    let dates = invented_picture("FR");

    assert!(dates.any_market_home_dates_unusable);
    assert!(dates.digital_dates.is_empty());
    assert!(
        all_lists(&dates)
            .iter()
            .all(|date| !date.contains("not-a-date"))
    );
}

#[test]
fn release_dates_missing_market_is_fetched_with_empty_market_lists() {
    let dates = invented_picture("JP");

    assert!(dates.fetched);
    assert_eq!(dates.market, "JP");
    assert!(dates.theatrical_dates.is_empty());
    assert!(dates.digital_dates.is_empty());
    assert!(dates.physical_dates.is_empty());
    assert_eq!(
        dates.any_market_theatrical_dates,
        ["2001-03-09", "2001-04-12"]
    );
    assert_eq!(dates.any_market_digital_dates, ["2001-07-01"]);
}
