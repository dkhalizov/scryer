use std::collections::HashMap;
use std::path::PathBuf;

use super::{DirectConfig, MetadataProvider, SeriesSource, pin_series_source};

fn config_from(pairs: &[(&str, &str)]) -> Result<DirectConfig, String> {
    let env = pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect::<HashMap<_, _>>();
    DirectConfig::from_lookup(|key| env.get(key).cloned())
}

/// A fresh directory under the system temp dir; removed by [`ScratchDir`]'s drop.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("scryer-direct-pin-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn provider_parse_defaults_to_smg() {
    assert_eq!(MetadataProvider::parse(None), Ok(MetadataProvider::Smg));
    assert_eq!(MetadataProvider::parse(Some("")), Ok(MetadataProvider::Smg));
    assert_eq!(
        MetadataProvider::parse(Some(" SMG ")),
        Ok(MetadataProvider::Smg)
    );
    assert_eq!(
        MetadataProvider::parse(Some("direct")),
        Ok(MetadataProvider::Direct)
    );
}

#[test]
fn provider_parse_unknown_is_error_naming_variable() {
    let error = MetadataProvider::parse(Some("tvmaze")).unwrap_err();
    assert!(error.contains("SCRYER_METADATA_PROVIDER"), "{error}");
}

#[test]
fn direct_config_requires_tmdb_token() {
    let error = config_from(&[]).unwrap_err();
    assert!(error.contains("SCRYER_TMDB_READ_TOKEN"), "{error}");
}

#[test]
fn series_source_defaults_tvdb_with_key_tmdb_without() {
    let token_only = config_from(&[("SCRYER_TMDB_READ_TOKEN", "tok-123")]).unwrap();
    assert_eq!(token_only.series_source(), SeriesSource::Tmdb);

    let with_key = config_from(&[
        ("SCRYER_TMDB_READ_TOKEN", "tok-123"),
        ("SCRYER_TVDB_API_KEY", "key-456"),
    ])
    .unwrap();
    assert_eq!(with_key.series_source(), SeriesSource::Tvdb);
}

#[test]
fn series_source_tvdb_without_key_is_error() {
    let error = config_from(&[
        ("SCRYER_TMDB_READ_TOKEN", "tok-123"),
        ("SCRYER_METADATA_SERIES_SOURCE", "tvdb"),
    ])
    .unwrap_err();
    assert!(error.contains("SCRYER_TVDB_API_KEY"), "{error}");
}

#[test]
fn direct_config_debug_redacts_keys() {
    let config = config_from(&[
        ("SCRYER_TMDB_READ_TOKEN", "tok-123"),
        ("SCRYER_TVDB_API_KEY", "key-456"),
        ("SCRYER_TVDB_PIN", "pin-789"),
    ])
    .unwrap();
    let rendered = format!("{config:?}");
    for secret in ["tok-123", "key-456", "pin-789"] {
        assert!(!rendered.contains(secret), "{rendered}");
    }
}

#[test]
fn series_source_pin_writes_then_accepts_same() {
    let dir = ScratchDir::new();
    pin_series_source(&dir.0, SeriesSource::Tvdb).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.0.join("metadata-series-source")).unwrap(),
        "tvdb\n"
    );
    pin_series_source(&dir.0, SeriesSource::Tvdb).unwrap();
}

#[test]
fn series_source_pin_refuses_switch() {
    let dir = ScratchDir::new();
    pin_series_source(&dir.0, SeriesSource::Tvdb).unwrap();
    let error = pin_series_source(&dir.0, SeriesSource::Tmdb).unwrap_err();
    assert!(error.contains("metadata-series-source"), "{error}");
}
