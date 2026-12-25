//! fork (P133): saving the System > k3s settings.

use super::*;

const KEY: &str = "rss_page_budget";

fn saved_value(settings: &crate::runtime_tuning::RuntimeTuningSettings) -> Option<i64> {
    settings
        .entries
        .iter()
        .find(|entry| entry.key == KEY)
        .expect("known setting")
        .saved_value
}

#[tokio::test]
async fn runtime_tuning_saves_for_the_next_start_and_resets() {
    let (app, actor) = bootstrap();
    let mut changed = app.runtime.events.settings_changed_broadcast.subscribe();
    let initial = app.runtime_tuning(&actor).await.expect("read");
    assert_eq!(saved_value(&initial), None);
    assert!(!initial.restart_required);

    let updated = app
        .update_runtime_tuning(&actor, vec![(KEY.to_string(), Some(20))])
        .await
        .expect("save");
    assert_eq!(saved_value(&updated), Some(20));
    assert!(updated.restart_required);
    assert_eq!(
        changed.try_recv().expect("settings event"),
        vec![crate::runtime_tuning::RUNTIME_TUNING_KEY.to_string()]
    );
    assert_eq!(app.runtime_tuning(&actor).await.expect("read"), updated);

    let reset = app
        .update_runtime_tuning(&actor, vec![(KEY.to_string(), None)])
        .await
        .expect("reset");
    assert_eq!(reset, initial);
}

#[tokio::test]
async fn runtime_tuning_needs_the_system_settings_permission() {
    let (app, _) = bootstrap();
    let viewer = test_user_with_app_permissions("runtime-tuning-viewer", AppPermissionMask::NONE);
    let denied = |error: AppError| {
        assert!(
            matches!(
                error,
                AppError::Unauthorized(_) | AppError::UnauthorizedReason { .. }
            ),
            "got {error:?}"
        );
    };
    denied(app.runtime_tuning(&viewer).await.expect_err("read"));
    denied(
        app.update_runtime_tuning(&viewer, vec![(KEY.to_string(), Some(20))])
            .await
            .expect_err("write"),
    );
    denied(app.restart_scryer(&viewer).await.expect_err("restart"));
}
