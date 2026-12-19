//! fork (P104): the plugins we run are committed, verified artifacts (D152).

use scryer_plugins::builtins::{
    BuiltinPluginAsset, NEWZNAB, TORZNAB, VENDORED, decode_builtin_wasm,
};

const PINS: &str = include_str!("../builtin-versions.json");
const OWN_DOCKERFILE: &str = include_str!("../../../docker/scryer-own-build.Dockerfile");

#[test]
fn every_committed_plugin_artifact_matches_its_pin() {
    let pins: serde_json::Value = serde_json::from_str(PINS).unwrap();
    let pins = pins["plugins"].as_object().unwrap();
    let assets: Vec<BuiltinPluginAsset> = [NEWZNAB, TORZNAB]
        .into_iter()
        .chain(VENDORED.iter().copied())
        .collect();
    assert_eq!(assets.len(), pins.len(), "one committed artifact per pin");
    for asset in assets {
        let descriptor: serde_json::Value = serde_json::from_str(asset.descriptor_json).unwrap();
        let id = descriptor["id"].as_str().unwrap();
        let pin = &pins[id];
        assert_eq!(descriptor["version"], pin["version"], "{id} version");
        let wasm = decode_builtin_wasm(asset).unwrap();
        assert_eq!(
            blake3::hash(&wasm).to_hex().as_str(),
            pin["wasm_blake3"].as_str().unwrap(),
            "{id} wasm digest"
        );
    }
}

#[test]
fn the_image_build_fetches_no_plugin() {
    for fetch in [
        "materialize-builtins",
        "cosign",
        "cdn.scryer.media",
        "--from=builtins",
    ] {
        assert!(
            !OWN_DOCKERFILE.contains(fetch),
            "Dockerfile still has {fetch}"
        );
    }
}
