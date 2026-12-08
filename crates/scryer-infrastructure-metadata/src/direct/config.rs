//! Env configuration for the direct metadata adapter and the per-install
//! series-source pin.

use std::path::Path;
use std::time::Duration;

use super::http::Secret;

const PROVIDER_VAR: &str = "SCRYER_METADATA_PROVIDER";
const TMDB_TOKEN_VAR: &str = "SCRYER_TMDB_READ_TOKEN";
const TVDB_KEY_VAR: &str = "SCRYER_TVDB_API_KEY";
const TVDB_PIN_VAR: &str = "SCRYER_TVDB_PIN";
const SERIES_SOURCE_VAR: &str = "SCRYER_METADATA_SERIES_SOURCE";

const TMDB_BASE: &str = "https://api.themoviedb.org/3";
const TVDB_BASE: &str = "https://api4.thetvdb.com/v4";
const TVMAZE_BASE: &str = "https://api.tvmaze.com";

pub const SERIES_SOURCE_PIN_FILE: &str = "metadata-series-source";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataProvider {
    Smg,
    Direct,
}

impl MetadataProvider {
    /// `None`, empty and `smg` are SMG; `direct` is the adapter. Trims, ignores case.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        let value = value.unwrap_or("").trim().to_ascii_lowercase();
        match value.as_str() {
            "" | "smg" => Ok(Self::Smg),
            "direct" => Ok(Self::Direct),
            other => Err(format!(
                "{PROVIDER_VAR} must be `smg` or `direct`, got `{other}`"
            )),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        Self::parse(std::env::var(PROVIDER_VAR).ok().as_deref())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesSource {
    Tvdb,
    Tmdb,
}

impl SeriesSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tvdb => "tvdb",
            Self::Tmdb => "tmdb",
        }
    }
}

/// `Debug` is derived: every secret sits in a [`Secret`], whose `Debug` redacts.
#[derive(Debug)]
pub struct DirectConfig {
    pub(super) tmdb_token: Secret,
    pub(super) tvdb_api_key: Option<Secret>,
    pub(super) tvdb_pin: Option<Secret>,
    pub(super) series_source: SeriesSource,
    pub(super) tmdb_base: String,
    pub(super) tvdb_base: String,
    pub(super) tvmaze_base: String,
    pub(super) timeout: Duration,
    pub(super) max_retries: u32,
    pub(super) throttled: bool,
}

impl DirectConfig {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let value = |key: &str| {
            get(key)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let tmdb_token = value(TMDB_TOKEN_VAR)
            .ok_or_else(|| format!("{TMDB_TOKEN_VAR} is required when {PROVIDER_VAR}=direct"))?;
        let tvdb_api_key = value(TVDB_KEY_VAR);
        let series_source = match value(SERIES_SOURCE_VAR)
            .map(|value| value.to_ascii_lowercase())
            .as_deref()
        {
            None if tvdb_api_key.is_some() => SeriesSource::Tvdb,
            None => SeriesSource::Tmdb,
            Some("tvdb") => SeriesSource::Tvdb,
            Some("tmdb") => SeriesSource::Tmdb,
            Some(other) => {
                return Err(format!(
                    "{SERIES_SOURCE_VAR} must be `tvdb` or `tmdb`, got `{other}`"
                ));
            }
        };
        if series_source == SeriesSource::Tvdb && tvdb_api_key.is_none() {
            return Err(format!("{SERIES_SOURCE_VAR}=tvdb needs {TVDB_KEY_VAR}"));
        }
        Ok(Self {
            tmdb_token: Secret::new(tmdb_token),
            tvdb_api_key: tvdb_api_key.map(Secret::new),
            tvdb_pin: value(TVDB_PIN_VAR).map(Secret::new),
            series_source,
            tmdb_base: TMDB_BASE.to_string(),
            tvdb_base: TVDB_BASE.to_string(),
            tvmaze_base: TVMAZE_BASE.to_string(),
            timeout: Duration::from_secs(30),
            max_retries: 2,
            throttled: true,
        })
    }

    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Tests and the app-level flow test: explicit bases, 500 ms timeout, 0 retries, unthrottled hosts.
    pub fn with_endpoints(
        tmdb_base: &str,
        tvdb_base: &str,
        tvmaze_base: &str,
        tmdb_token: &str,
        tvdb_api_key: Option<&str>,
        series_source: SeriesSource,
    ) -> Self {
        let base = |value: &str| value.trim_end_matches('/').to_string();
        Self {
            tmdb_token: Secret::new(tmdb_token),
            tvdb_api_key: tvdb_api_key.map(Secret::new),
            tvdb_pin: None,
            series_source,
            tmdb_base: base(tmdb_base),
            tvdb_base: base(tvdb_base),
            tvmaze_base: base(tvmaze_base),
            timeout: Duration::from_millis(500),
            max_retries: 0,
            throttled: false,
        }
    }

    pub fn series_source(&self) -> SeriesSource {
        self.series_source
    }
}

/// The series source is fixed per install: synthetic series ids and episode
/// numbering differ between sources. The first direct start writes the pin;
/// a later start asking for the other source refuses to run.
pub fn pin_series_source(data_dir: &Path, source: SeriesSource) -> Result<(), String> {
    let path = data_dir.join(SERIES_SOURCE_PIN_FILE);
    match std::fs::read_to_string(&path) {
        Ok(pinned) if pinned.trim() == source.as_str() => Ok(()),
        Ok(pinned) => Err(format!(
            "{} pins the metadata series source to `{}`, but this start asks for `{}`; \
             the series source is fixed per install",
            path.display(),
            pinned.trim(),
            source.as_str()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::write(&path, format!("{}\n", source.as_str()))
                .map_err(|error| format!("cannot write {}: {error}", path.display()))
        }
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
