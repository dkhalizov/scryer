//! Live contract checks against the real TMDB, TVDB and TVmaze APIs (P74 T8).
//!
//! Ignored: run by hand only, never in CI or the checkpoint. Keys and ids come
//! from the environment, so no real id is committed:
//!
//! ```text
//! SCRYER_TMDB_READ_TOKEN=... SCRYER_TVDB_API_KEY=... \
//! SCRYER_LIVE_TMDB_MOVIE_ID=... SCRYER_LIVE_TMDB_TV_ID=... SCRYER_LIVE_TVDB_SERIES_ID=... \
//! cargo nextest run -p scryer-infrastructure-metadata --run-ignored ignored-only live_
//! ```

use std::collections::HashSet;

use super::http::Fetched;
use super::{DirectConfig, DirectMetadataGateway};

/// Names the variable only, never its value.
fn required(name: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| panic!("set {name} to run this live test"))
}

fn required_id(name: &str) -> i64 {
    required(name)
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("{name} must be a numeric id"))
}

fn live_gateway() -> DirectMetadataGateway {
    required("SCRYER_TMDB_READ_TOKEN");
    DirectMetadataGateway::new(DirectConfig::from_env().unwrap_or_else(|error| panic!("{error}")))
}

fn found<T>(fetched: Fetched<T>, what: &str) -> T {
    match fetched {
        Fetched::Found(value) => value,
        Fetched::NotFound => panic!("{what}: provider answered 404"),
    }
}

#[tokio::test]
#[ignore = "live API, needs keys; run by hand"]
async fn live_tmdb_movie_contract() {
    let id = required_id("SCRYER_LIVE_TMDB_MOVIE_ID");
    let movie = found(
        live_gateway()
            .fetch_tmdb_movie(id, "eng", "us")
            .await
            .expect("tmdb movie fetch"),
        "tmdb movie",
    );
    assert!(!movie.name.trim().is_empty(), "movie has no name");
    assert!(movie.year.is_some(), "movie has no year");
    assert!(
        movie.movie_release_dates.as_ref().is_some_and(|dates| dates.fetched),
        "release dates not fetched"
    );
}

#[tokio::test]
#[ignore = "live API, needs keys; run by hand"]
async fn live_tmdb_tv_contract() {
    let id = required_id("SCRYER_LIVE_TMDB_TV_ID");
    let series = found(
        live_gateway()
            .fetch_tmdb_series(id, "eng", true)
            .await
            .expect("tmdb tv fetch"),
        "tmdb tv",
    );
    assert!(
        series
            .episodes
            .iter()
            .any(|episode| episode.season_number == 1 && episode.episode_number == 1),
        "no S01E01 among {} episodes",
        series.episodes.len()
    );
}

#[tokio::test]
#[ignore = "live API, needs keys; run by hand"]
async fn live_tvdb_series_contract() {
    required("SCRYER_TVDB_API_KEY");
    let id = required_id("SCRYER_LIVE_TVDB_SERIES_ID");
    // Found also proves the login: every TVDB call needs its token.
    let series = found(
        live_gateway()
            .fetch_tvdb_series(id, "eng", true, false)
            .await
            .expect("tvdb series fetch"),
        "tvdb series",
    );
    assert!(!series.seasons.is_empty(), "series has no seasons");
    let mut seen = HashSet::new();
    for episode in &series.episodes {
        assert!(
            episode.season_number >= 0,
            "episode {} has season {}",
            episode.tvdb_id,
            episode.season_number
        );
        assert!(
            seen.insert((episode.season_number, episode.episode_number)),
            "duplicate S{:02}E{:02}",
            episode.season_number,
            episode.episode_number
        );
    }
}

#[tokio::test]
#[ignore = "live API, needs keys; run by hand"]
async fn live_tvmaze_aliases_contract() {
    let id = required_id("SCRYER_LIVE_TVDB_SERIES_ID");
    // Aliases may be empty; the contract is the lookup and akas shapes parsing.
    live_gateway()
        .tvmaze_aliases(Some(id), None)
        .await
        .expect("tvmaze aliases");
}
