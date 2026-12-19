// fork (P104): vendored plugins are seeded at startup (D152).
use super::*;

const VENDORED_WASM: &[u8] = b"vendored qbittorrent wasm";

async fn vendored_qbittorrent(h: &TestHarness) -> Vec<u8> {
    let mut descriptor =
        make_runtime_plugin_load("qbittorrent", "download_client", "qbittorrent").descriptor;
    descriptor.version = "4.0.2".to_string();
    h.plugin_descriptor_loader
        .register(VENDORED_WASM, descriptor);
    compress_zstd(VENDORED_WASM.to_vec(), SQLITE_PLUGIN_WASM_ZSTD_LEVEL)
        .await
        .unwrap()
}

#[tokio::test]
async fn vendored_seed_inserts_a_first_party_install_once() {
    let h = bootstrap_plugins(None);
    let wasm_zstd = vendored_qbittorrent(&h).await;
    let artifacts = [(wasm_zstd.as_slice(), "qBittorrent\n")];

    h.app.seed_vendored_plugins(&artifacts).await.unwrap();
    h.app.seed_vendored_plugins(&artifacts).await.unwrap();

    let installations = h.plugin_repo.installations.lock().await.clone();
    assert_eq!(installations.len(), 1);
    let installation = &installations[0];
    assert_eq!(installation.plugin_id, "qbittorrent");
    assert_eq!(installation.version, "4.0.2");
    assert_eq!(installation.source_kind, PluginSourceKind::Downloaded);
    assert_eq!(installation.support_tier, PluginSupportTier::Official);
    assert_eq!(installation.description, "qBittorrent");
    // The second run matched the stored digest without compiling the WASM.
    assert_eq!(h.plugin_descriptor_loader.load_count(), 1);

    let payload = h
        .plugin_repo
        .get_plugin_installation_wasm_payload("qbittorrent")
        .await
        .unwrap()
        .expect("seeded payload");
    let loaded = load_runtime_plugin_from_persisted_installation_payload(installation, &payload)
        .await
        .unwrap();
    assert!(
        loaded.first_party,
        "first-party host bindings need an Official digest-pinned row"
    );
    assert_eq!(loaded.wasm_bytes, VENDORED_WASM);
}

#[tokio::test]
async fn vendored_seed_replaces_an_installed_different_version_in_place() {
    let h = bootstrap_plugins(None);
    let existing = make_installation_with_type(
        "qbittorrent",
        "4.0.3",
        "download_client",
        "qbittorrent",
        false,
        false,
    );
    h.plugin_repo
        .installations
        .lock()
        .await
        .push(existing.clone());
    let wasm_zstd = vendored_qbittorrent(&h).await;

    h.app
        .seed_vendored_plugins(&[(wasm_zstd.as_slice(), "qBittorrent")])
        .await
        .unwrap();

    let installations = h.plugin_repo.installations.lock().await.clone();
    assert_eq!(installations.len(), 1);
    let installation = &installations[0];
    assert_eq!(installation.id, existing.id);
    assert_eq!(installation.version, "4.0.2");
    assert!(!installation.is_enabled, "the operator's toggle survives");
    assert!(installation_is_first_party(installation));
    let payload = h
        .plugin_repo
        .get_plugin_installation_wasm_payload("qbittorrent")
        .await
        .unwrap()
        .expect("seeded payload");
    assert_eq!(payload.bytes, wasm_zstd);
}
