//! fork (P104): the plugins we run are committed, verified artifacts (D152).

use std::collections::BTreeMap;

use scryer_application::{ExternalPluginWasm, IndexerPluginProvider, PluginDescriptorLoader};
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
    for fetch in ["materialize-builtins", "cosign", "--from=builtins"] {
        assert!(
            !OWN_DOCKERFILE.contains(fetch),
            "Dockerfile still has {fetch}"
        );
    }
}

/// fork (P161, D182): no file names a server of the original project, so nothing
/// can contact one by default. The hash domain `scryer.media-request…` is not one.
#[test]
fn no_file_names_a_server_of_the_original_project() {
    let output = std::process::Command::new("git")
        .args([
            "grep",
            "--untracked",
            "-nIiE",
            r"scryer\.media([^-]|$)",
            "--",
        ])
        // A Windows assembly identity, a signed fixture, and the record of where
        // the committed plugins came from (not compiled in).
        .arg(":!crates/scryer/resources/windows/scryer.exe.manifest")
        .arg(":!crates/scryer-application/test-fixtures/sigstore/fanzub-catalog-v2.1.0.json")
        .arg(":!crates/scryer-plugins/builtins/provenance.json")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .output()
        .unwrap();
    // 1 is "no match"; 0 is a match and anything else a failed search.
    assert_eq!(
        output.status.code(),
        Some(1),
        "remove these addresses:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn initialize_wasm_runtime() {
    let _ = scryer_plugins::initialize_wasm_runtime_at(
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("scryer-wasmtime-vendored-cache"),
    );
}

/// Seeding hands each artifact to this loader and these validators in
/// production; the application tests use a mock loader.
#[test]
fn every_vendored_artifact_loads_and_validates_on_this_host() {
    initialize_wasm_runtime();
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

/// fork (P146): the tracker engine starts as it does at boot, may resolve
/// tracker addresses only as first party, and offers the trackers we use.
/// Nothing here can reach a tracker: the field call runs without network
/// grants and the configured address does not resolve.
#[tokio::test(flavor = "multi_thread")]
async fn the_tracker_engine_offers_the_trackers_we_use() {
    initialize_wasm_runtime();
    let asset = VENDORED
        .iter()
        .find(|asset| asset.descriptor_json.contains("\"cardigann-engine\""))
        .unwrap();
    let wasm = decode_builtin_wasm(*asset).unwrap();
    let descriptor = WasmPluginDescriptorLoader
        .validate_startup_component(&wasm)
        .unwrap();
    assert_eq!(descriptor.id, "cardigann-engine");
    assert_eq!(descriptor.provider_type(), "cardigann");
    let capabilities = &descriptor.indexer().unwrap().capabilities;
    assert!(capabilities.resolve_network_endpoints);

    let field = |key: &str| {
        descriptor
            .config_fields()
            .iter()
            .find(|field| field.key == key)
            .unwrap_or_else(|| panic!("no {key} field"))
    };
    field("definition_yaml");
    let offered: Vec<&str> = field("definition")
        .options
        .iter()
        .map(|option| option.value.as_str())
        .collect();
    let trackers = [
        "1337x",
        "kinozal",
        "kinozal-magnet",
        "noname-club",
        "sktorrent-org",
        "thepiratebay",
    ];
    for definition in trackers.into_iter().chain(["custom"]) {
        assert!(offered.contains(&definition), "{definition} not offered");
    }

    let config: scryer_domain::IndexerConfig = serde_json::from_value(serde_json::json!({
        "id": "tracker", "name": "Tracker", "provider_type": "cardigann",
        "base_url": "http://tracker.invalid/", "is_enabled": true,
        "enable_interactive_search": true, "enable_auto_search": true,
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap();
    let provider = |first_party| {
        let plugin = ExternalPluginWasm {
            bytes: &wasm,
            first_party,
        };
        scryer_plugins::build_indexer_plugin_provider(&[plugin], &[])
    };
    assert!(
        provider(false).client_for_provider(&config).is_none(),
        "needs the first-party grant"
    );
    let provider = provider(true);
    assert!(
        provider
            .search_semantics_version_for_provider("cardigann")
            .is_some(),
        "fork (P159): without it every walk searches the tracker again"
    );
    let secrets: Vec<String> = provider
        .config_fields_for_provider("cardigann")
        .into_iter()
        .filter(|field| field.field_type == scryer_domain::ConfigFieldType::Password)
        .map(|field| field.key)
        .collect();
    assert_eq!(secrets, ["extra_field_data_json", "password", "cookie"]);
    let client = provider.client_for_provider(&config).unwrap();
    for definition in trackers {
        let values = BTreeMap::from([("definition".to_string(), definition.to_string())]);
        let answer = client
            .dynamic_config_fields(&values)
            .await
            .unwrap()
            .unwrap();
        let hides = |key: &str| answer.hidden_field_keys.iter().any(|hidden| hidden == key);
        let needs_login = ["kinozal", "kinozal-magnet", "sktorrent-org"].contains(&definition);
        assert_eq!(hides("password"), !needs_login, "{definition} login");
    }
}
