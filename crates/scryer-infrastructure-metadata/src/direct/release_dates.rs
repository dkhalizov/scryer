//! TMDB `release_dates` into Scryer's per-market release buckets (Radarr parity).
//!
//! Types: 1 Premiere, 2 Theatrical (limited), 3 Theatrical, 4 Digital,
//! 5 Physical, 6 TV. Premiere and TV never count, so a festival premiere
//! does not open `in_cinemas`.

use chrono::NaiveDate;
use scryer_domain::MovieReleaseDates;

#[derive(serde::Deserialize)]
pub(super) struct TmdbCountryReleases {
    pub iso_3166_1: String,
    pub release_dates: Vec<TmdbReleaseDate>,
}

#[derive(serde::Deserialize)]
pub(super) struct TmdbReleaseDate {
    #[serde(rename = "type")]
    pub kind: i32,
    pub release_date: String,
    #[serde(default)]
    pub certification: String,
}

/// `YYYY-MM-DD` from a TMDB timestamp such as `2001-03-09T00:00:00.000Z`.
fn iso_date(value: &str) -> Option<String> {
    let date = value.trim().get(..10)?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .map(|date| date.format("%Y-%m-%d").to_string())
}

pub(super) fn bucket_release_dates(
    results: &[TmdbCountryReleases],
    market: &str,
) -> MovieReleaseDates {
    let market = market.trim().to_ascii_uppercase();
    let mut out = MovieReleaseDates {
        market,
        fetched: true,
        ..Default::default()
    };
    for country in results {
        let in_market = country.iso_3166_1.trim().eq_ignore_ascii_case(&out.market);
        for release in &country.release_dates {
            let date = iso_date(&release.release_date);
            let (market_dates, any_market_dates) = match release.kind {
                2 | 3 => (
                    &mut out.theatrical_dates,
                    &mut out.any_market_theatrical_dates,
                ),
                4 => (&mut out.digital_dates, &mut out.any_market_digital_dates),
                5 => (&mut out.physical_dates, &mut out.any_market_physical_dates),
                _ => continue,
            };
            let Some(date) = date else {
                if matches!(release.kind, 4 | 5) {
                    out.any_market_home_dates_unusable = true;
                }
                continue;
            };
            if in_market {
                market_dates.push(date.clone());
            }
            any_market_dates.push(date);
        }
    }
    for dates in [
        &mut out.theatrical_dates,
        &mut out.digital_dates,
        &mut out.physical_dates,
        &mut out.any_market_theatrical_dates,
        &mut out.any_market_digital_dates,
        &mut out.any_market_physical_dates,
    ] {
        dates.sort();
        dates.dedup();
    }
    out
}

#[cfg(test)]
#[path = "release_dates_tests.rs"]
mod tests;
