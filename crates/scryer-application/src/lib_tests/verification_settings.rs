use super::*;

/// Import copies verify at quick depth until the operator opts up, so an
/// install that has never touched the preference gets quick.
#[tokio::test]
async fn verification_depth_defaults_to_quick() {
    let (app, actor) = bootstrap();

    let settings = app
        .get_verification_settings(&actor)
        .await
        .expect("read verification settings");

    assert_eq!(settings.depth, VerificationDepth::Quick);
    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::Quick
    );
}

/// The default only covers an unset preference: an operator's explicit `full`
/// is read back as full, not replaced by the quick default.
#[tokio::test]
async fn unset_verification_depth_reads_quick_and_explicit_full_stays_full() {
    let (app, actor) = bootstrap();
    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::Quick
    );

    app.services
        .config
        .settings
        .upsert_setting_json(
            SETTINGS_SCOPE_MEDIA,
            VERIFICATION_DEPTH_KEY,
            None,
            "\"full\"".to_string(),
            SETTINGS_SOURCE_TYPED_GRAPHQL,
            None,
        )
        .await
        .expect("save explicit full depth");

    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::Full
    );
    assert_eq!(
        app.get_verification_settings(&actor)
            .await
            .expect("read verification settings")
            .depth,
        VerificationDepth::Full
    );
}

/// The preference round-trips through the settings store in both directions.
#[tokio::test]
async fn verification_depth_round_trips_through_settings() {
    let (app, actor) = bootstrap();

    let saved = app
        .update_verification_settings(
            &actor,
            UpdateVerificationSettings {
                depth: VerificationDepth::Quick,
            },
        )
        .await
        .expect("save quick verification depth");
    assert_eq!(saved.depth, VerificationDepth::Quick);
    assert_eq!(
        app.get_verification_settings(&actor)
            .await
            .expect("read back quick depth")
            .depth,
        VerificationDepth::Quick
    );
    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::Quick
    );

    let restored = app
        .update_verification_settings(
            &actor,
            UpdateVerificationSettings {
                depth: VerificationDepth::Full,
            },
        )
        .await
        .expect("save full verification depth");
    assert_eq!(restored.depth, VerificationDepth::Full);
    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::Full
    );
}

/// A corrupt or unknown stored value is not read as either depth on its own
/// terms: the resolver falls back to the documented default.
#[tokio::test]
async fn unparseable_verification_depth_falls_back_to_the_default() {
    let (app, actor) = bootstrap();

    app.services
        .config
        .settings
        .upsert_setting_json(
            SETTINGS_SCOPE_MEDIA,
            VERIFICATION_DEPTH_KEY,
            None,
            "\"shallow\"".to_string(),
            SETTINGS_SOURCE_TYPED_GRAPHQL,
            None,
        )
        .await
        .expect("seed unsupported depth value");

    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::default()
    );
    assert_eq!(
        app.get_verification_settings(&actor)
            .await
            .expect("read verification settings")
            .depth,
        VerificationDepth::default()
    );
}

/// Writing the preference requires the system-settings permission (C-side of
/// the recycle-bin pattern this follows).
#[tokio::test]
async fn updating_verification_depth_requires_system_settings_permission() {
    let (app, _) = bootstrap();
    let viewer =
        test_user_with_app_permissions("verification-depth-viewer", AppPermissionMask::NONE);

    let error = app
        .update_verification_settings(
            &viewer,
            UpdateVerificationSettings {
                depth: VerificationDepth::Full,
            },
        )
        .await
        .expect_err("viewer must not be able to change verification");

    assert!(
        matches!(
            error,
            AppError::Unauthorized(_) | AppError::UnauthorizedReason { .. }
        ),
        "got {error:?}"
    );
    assert_eq!(
        app.resolve_verification_depth().await,
        VerificationDepth::Quick
    );
}

/// fork (P139): a day count that leaves the date range is refused, and one
/// stored before the bound existed no longer panics where it is subtracted.
#[tokio::test]
async fn day_counts_outside_the_date_range_are_refused_and_clamped() {
    let (app, actor) = bootstrap();
    let mut settings = app.get_acquisition_settings(&actor).await.unwrap();
    settings.long_tail_reconverge_days = 2_000_000_000;
    assert!(
        app.update_acquisition_settings(&actor, settings)
            .await
            .is_err()
    );
    assert!(
        app.update_general_settings(
            &actor,
            UpdateGeneralSettings {
                history_retention_days: Some(2_000_000_000),
                api_explorer_enabled: None,
                experimental_features_enabled: None,
                personalized_discovery_enabled: None,
                srrdb_filename_recovery_enabled: None,
                keep_history_forever: None,
                image_cache_max_size_mb: None,
                plugin_http_ca_bundle_pem: None,
            },
        )
        .await
        .is_err()
    );

    for (scope, key) in [
        (
            SETTINGS_SCOPE_SYSTEM,
            crate::acquisition::convergence::ACQUISITION_LONG_TAIL_RECONVERGE_DAYS_KEY,
        ),
        (SETTINGS_SCOPE_SYSTEM, crate::HISTORY_RETENTION_DAYS_KEY),
        (SETTINGS_SCOPE_MEDIA, crate::RECYCLE_BIN_RETENTION_DAYS_KEY),
    ] {
        app.services
            .config
            .settings
            .upsert_setting_json(
                scope,
                key,
                None,
                "2000000000".to_string(),
                SETTINGS_SOURCE_TYPED_GRAPHQL,
                None,
            )
            .await
            .unwrap();
    }

    let window = app
        .convergence_settings()
        .await
        .unwrap()
        .long_tail_reconverge
        .expect("the window stays on");
    let _ = Utc::now() - window;
    let general = app.get_general_settings(&actor).await.unwrap();
    let _ = Utc::now() - chrono::Duration::days(i64::from(general.history_retention_days));
    let (_, _, retention_days) = app.recycle_bin_config_values().await;
    let _ = Utc::now() - chrono::Duration::days(i64::from(retention_days));
}
