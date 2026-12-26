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
    // The first seed reads the descriptor and validates the install (two loads).
    let loads_after_first = h.plugin_descriptor_loader.load_count();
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
    assert_eq!(h.plugin_descriptor_loader.load_count(), loads_after_first);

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

fn assert_vendored_refusal(error: AppError) {
    match error {
        AppError::ValidationRefused {
            reason, message, ..
        } => {
            assert_eq!(reason, crate::error_reasons::plugins::VENDORED);
            assert_eq!(message, "Plugins are bundled with this Scryer build.");
        }
        other => panic!("expected the vendored refusal, got {other:?}"),
    }
}

/// Unit tests start with the catalog open (upstream's catalog tests); every
/// other build starts shut, see tests/vendored_plugins.rs.
fn vendored_harness(settings: Arc<MockSettingsStore>) -> TestHarness {
    let h = bootstrap_plugins_with_settings(Some(MockPluginProvider::new()), settings);
    h.app
        .runtime
        .plugins
        .plugins_vendored
        .store(true, Ordering::Relaxed);
    h
}

#[tokio::test]
async fn vendored_mode_refuses_catalog_install_and_upgrade() {
    let h = vendored_harness(MockSettingsStore::with_plugin_auto_update(false));
    h.plugin_repo
        .store_catalog_fixture_json(&make_catalog_fixture_json(&[
            auto_update_catalog_entry("prowlarr", "1.2.4", true),
            auto_update_catalog_entry("newplug", "1.0.0", true),
        ]))
        .await
        .unwrap();
    seed_auto_update_installation(&h, official_catalog_installation("prowlarr", "1.2.3")).await;

    assert_vendored_refusal(h.app.install_plugin(&admin(), "newplug").await.unwrap_err());
    assert_vendored_refusal(
        h.app
            .begin_install_plugin(&admin(), "newplug")
            .await
            .unwrap_err(),
    );
    assert_vendored_refusal(
        h.app
            .upgrade_plugin(&admin(), "prowlarr")
            .await
            .unwrap_err(),
    );
    assert_vendored_refusal(
        h.app
            .begin_upgrade_plugin(&admin(), "prowlarr")
            .await
            .unwrap_err(),
    );
    // Paths that skip the request checks (auto-update, repair, restore) meet
    // the same refusal where the catalog download is prepared.
    let reporter = PluginInstallProgressReporter::new(&h.app, "system", "prowlarr");
    assert_vendored_refusal(
        h.app
            .perform_catalog_upgrade("prowlarr", &reporter)
            .await
            .unwrap_err(),
    );
    assert!(
        h.plugin_repo
            .get_plugin_installation("newplug")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(stored_installation(&h, "prowlarr").await.version, "1.2.3");
}

#[tokio::test]
async fn vendored_mode_catalog_refresh_fetches_nothing() {
    let h = vendored_harness(MockSettingsStore::with_plugin_auto_update(false));

    h.app.refresh_plugin_catalog_internal().await.unwrap();

    assert!(h.plugin_repo.catalog_sources.lock().await.is_empty());
}

// fork (P161): the cached catalog names the original project's servers.
#[tokio::test]
async fn vendored_mode_offers_no_rule_pack_from_a_cached_catalog() {
    let h = vendored_harness(MockSettingsStore::with_plugin_auto_update(false));
    let catalog = serde_json::json!({
        "plugins": [],
        "rule_packs": [{
            "id": "fixture-pack", "name": "Fixture", "description": "Test",
            "author": "fixture", "version": "0.1.0",
            "url": "https://example.test/pack.json"
        }]
    });
    h.plugin_repo
        .store_catalog_fixture_json(&catalog.to_string())
        .await
        .unwrap();

    assert_vendored_refusal(h.app.list_rule_pack_registry(&admin()).await.unwrap_err());
}

// fork (P151)
#[tokio::test]
async fn vendored_mode_scheduled_registry_refresh_is_an_idle_check() {
    let h = vendored_harness(MockSettingsStore::with_plugin_auto_update(false));

    h.app
        .run_scheduled_job_now(
            JobKey::PluginRegistryRefresh,
            JobTriggerSource::ScheduledInterval,
        )
        .await
        .unwrap();

    assert!(
        h.app
            .runtime
            .jobs
            .job_run_tracker
            .all_idle_checks()
            .await
            .contains_key(&JobKey::PluginRegistryRefresh),
        "nothing to fetch, so no run is recorded"
    );
}

#[tokio::test]
async fn vendored_mode_keeps_plugin_auto_update_off() {
    let h = vendored_harness(MockSettingsStore::with_plugin_auto_update(true));

    assert!(
        !h.app
            .load_plugin_auto_update_settings()
            .await
            .unwrap()
            .enabled
    );
    assert_vendored_refusal(
        h.app
            .update_plugin_auto_update_settings(
                &admin(),
                crate::UpdatePluginAutoUpdateSettings { enabled: true },
            )
            .await
            .unwrap_err(),
    );
}

#[tokio::test]
async fn vendored_mode_restore_recovery_fetches_nothing() {
    let h = vendored_harness(MockSettingsStore::with_plugin_auto_update(false));
    let restored = official_catalog_installation("prowlarr", "1.2.3");
    h.plugin_repo
        .installations
        .lock()
        .await
        .push(restored.clone());

    h.app
        .recover_restored_plugins_after_backup_restore()
        .await
        .unwrap();

    assert_eq!(stored_installation(&h, "prowlarr").await.version, "1.2.3");
    assert!(h.plugin_repo.catalog_sources.lock().await.is_empty());
}

// fork (P139)
#[tokio::test]
async fn a_vendored_plugin_is_not_uninstalled() {
    let h = bootstrap_plugins(None);
    let wasm_zstd = vendored_qbittorrent(&h).await;
    h.app
        .seed_vendored_plugins(&[(wasm_zstd.as_slice(), "qBittorrent")])
        .await
        .unwrap();

    let error = h
        .app
        .uninstall_plugin(&admin(), "qbittorrent")
        .await
        .expect_err("the next start would seed it again");

    assert!(matches!(
        error,
        AppError::ValidationRefused {
            reason: crate::error_reasons::plugins::CANNOT_UNINSTALL_BUILT_PLUGINS,
            ..
        }
    ));
    assert_eq!(h.plugin_repo.installations.lock().await.len(), 1);
}

#[tokio::test]
async fn vendored_seed_restores_a_missing_payload_on_a_matching_row() {
    let h = bootstrap_plugins(None);
    let wasm_zstd = vendored_qbittorrent(&h).await;
    let artifacts = [(wasm_zstd.as_slice(), "qBittorrent")];
    h.app.seed_vendored_plugins(&artifacts).await.unwrap();
    // A restored backup can bring the row back without its WASM.
    h.plugin_repo.payloads.lock().await.clear();

    h.app.seed_vendored_plugins(&artifacts).await.unwrap();

    let payload = h
        .plugin_repo
        .get_plugin_installation_wasm_payload("qbittorrent")
        .await
        .unwrap()
        .expect("payload restored");
    assert_eq!(payload.bytes, wasm_zstd);
}

// fork (P108): the vendored reads hide catalog updates and installs.
/// A cached catalog offering an update to installed `alpha` and an install of
/// `beta`; asserts the open catalog shows both, then turns vendoring on.
async fn vendored_harness_with_cached_offers() -> TestHarness {
    let h = bootstrap_plugins(Some(MockPluginProvider::new()));
    h.plugin_repo
        .store_catalog_fixture_json(&make_catalog_fixture_json(&[
            catalog_entry("alpha", "0.2.0", false, Some("https://example.com/a.wasm")),
            catalog_entry("beta", "1.0.0", false, Some("https://example.com/b.wasm")),
        ]))
        .await
        .unwrap();
    h.plugin_repo
        .installations
        .lock()
        .await
        .push(make_installation("alpha", "0.1.0", false, true));
    // Control: with the catalog open the same cache offers both.
    let open = h.app.list_available_plugins(&admin()).await.unwrap();
    assert_eq!(open.len(), 2);
    assert!(open.iter().any(|p| p.id == "alpha" && p.update_available));

    h.app
        .runtime
        .plugins
        .plugins_vendored
        .store(true, Ordering::Relaxed);
    // The control above read the catalogue once.
    h.plugin_repo
        .catalog_source_list_calls
        .store(0, Ordering::SeqCst);
    h
}

fn assert_only_installed_alpha_without_update(result: &[crate::RegistryPlugin]) {
    assert_eq!(result.len(), 1, "no installable catalog entries");
    let alpha = &result[0];
    assert_eq!(alpha.id, "alpha");
    assert!(alpha.is_installed);
    assert!(!alpha.update_available);
    assert_eq!(alpha.version, "0.1.0");
}

#[tokio::test]
async fn vendored_mode_plugin_list_offers_no_updates_or_installs() {
    let h = vendored_harness_with_cached_offers().await;

    let result = h.app.list_available_plugins(&admin()).await.unwrap();

    assert_only_installed_alpha_without_update(&result);
    assert_eq!(h.app.plugin_update_count(&admin()).await.unwrap(), 0);
    assert_eq!(
        h.plugin_repo
            .catalog_source_list_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a vendored build drops the cached catalogue, so it does not read it (P138)"
    );
}

/// The setup wizard calls refreshPluginCatalog; it must not error.
#[tokio::test]
async fn vendored_mode_catalog_refresh_succeeds_with_no_available_entries() {
    let h = vendored_harness_with_cached_offers().await;
    let sources_before = h.plugin_repo.catalog_sources.lock().await.len();

    let result = h.app.refresh_plugin_catalog(&admin()).await.unwrap();

    assert_only_installed_alpha_without_update(&result);
    assert_eq!(
        h.plugin_repo.catalog_sources.lock().await.len(),
        sources_before,
        "nothing fetched"
    );
}
