//! fork (P104): outside unit tests the plugin catalog is shut from
//! construction, before startup seeding or anything else runs (D152).

use scryer_application::parity_support::bootstrap;
use scryer_application::{AppError, UpdatePluginAutoUpdateSettings, error_reasons};

fn assert_vendored_refusal<T: std::fmt::Debug>(result: Result<T, AppError>) {
    let error = result.unwrap_err();
    assert_eq!(
        error.validation_reason(),
        Some(error_reasons::plugins::VENDORED),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_fresh_runtime_never_reaches_the_plugin_catalog() {
    let (app, admin) = bootstrap();

    // A no-op: without the gate this fetches the remote catalog and fails.
    app.refresh_plugin_catalog_internal().await.unwrap();
    app.recover_restored_plugins_after_backup_restore()
        .await
        .unwrap();
    assert_vendored_refusal(app.install_plugin(&admin, "qbittorrent").await);
    assert_vendored_refusal(app.begin_install_plugin(&admin, "qbittorrent").await);
    assert_vendored_refusal(app.upgrade_plugin(&admin, "qbittorrent").await);
    assert_vendored_refusal(app.begin_upgrade_plugin(&admin, "qbittorrent").await);
    assert_vendored_refusal(
        app.install_manual_plugin(&admin, "https://github.com/example/plugin")
            .await,
    );
    assert_vendored_refusal(
        app.update_plugin_auto_update_settings(
            &admin,
            UpdatePluginAutoUpdateSettings { enabled: true },
        )
        .await,
    );
}
