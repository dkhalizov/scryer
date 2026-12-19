//! fork (P104): the plugins we run are committed, verified artifacts (D152).

use scryer_application::PluginDescriptorLoader;
use scryer_plugins::WasmPluginDescriptorLoader;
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

/// Seeding hands each artifact to this loader and these validators in
/// production; the application tests use a mock loader.
#[test]
fn every_vendored_artifact_loads_and_validates_on_this_host() {
    let _ = scryer_plugins::initialize_wasm_runtime_at(
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("scryer-wasmtime-vendored-cache"),
    );
    for asset in VENDORED {
        let committed: serde_json::Value = serde_json::from_str(asset.descriptor_json).unwrap();
        let wasm = decode_builtin_wasm(*asset).unwrap();
        let descriptor = WasmPluginDescriptorLoader
            .load_descriptor_from_wasm_bytes(&wasm)
            .unwrap();
        assert_eq!(descriptor.id, committed["id"].as_str().unwrap());
        assert_eq!(descriptor.version, committed["version"].as_str().unwrap());
        scryer_plugin_sdk::validate_plugin_descriptor_sdk_contract(
            &descriptor,
            scryer_plugin_sdk::SDK_VERSION,
        )
        .unwrap();
        scryer_plugin_sdk::validate_plugin_descriptor_host_permissions(&descriptor).unwrap();
        if descriptor.id == "opensubtitles" {
            // What binding_allowed_for_plugin needs for SmgOpenSubtitlesApiKey.
            assert_eq!(descriptor.plugin_type(), "subtitle_provider");
            assert_eq!(descriptor.provider_type(), "opensubtitles");
        }
    }
}
