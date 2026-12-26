//! P156, D180: a stored factor change carries the new session version.

use super::*;
use scryer_application::{
    TotpCredentialRecord, TotpEnrollmentChallengeRecord, TotpRepository, WebauthnCredentialRecord,
    WebauthnRepository,
};

async fn assert_session_version(users: &UserStore, user_id: &str, expected: Option<&str>) {
    assert_eq!(
        users
            .auth_session_version(user_id)
            .await
            .expect("load session version")
            .as_deref(),
        expected
    );
}

async fn assert_factor_changes_rotate_the_session(
    users: &UserStore,
    totp: &crate::TotpStore,
    webauthn: &crate::WebauthnStore,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    let user = |name: &str| scryer_domain::User {
        id: Id::new().0,
        username: name.to_string(),
        password_hash: None,
        password_change_required: false,
        account_kind: Default::default(),
        authorization: Default::default(),
    };
    let owner = UserRepository::create(users, user("factor_owner")).await?;
    let other = UserRepository::create(users, user("factor_other")).await?;
    let first = users.auth_session_version(&owner.id).await?;
    let other_version = users.auth_session_version(&other.id).await?;

    totp.create_enrollment_challenge(TotpEnrollmentChallengeRecord {
        id: "challenge".to_string(),
        user_id: owner.id.clone(),
        auth_session_version: first.clone(),
        secret_base32: "JBSWY3DPEHPK3PXP".to_string(),
        algorithm: "SHA1".to_string(),
        digits: 6,
        period_seconds: 30,
        created_at: now.clone(),
        expires_at: (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339(),
    })
    .await?;
    let credential = TotpCredentialRecord {
        id: "totp".to_string(),
        user_id: owner.id.clone(),
        secret_base32: "JBSWY3DPEHPK3PXP".to_string(),
        algorithm: "SHA1".to_string(),
        digits: 6,
        period_seconds: 30,
        last_accepted_step: None,
        created_at: now.clone(),
        updated_at: now.clone(),
        last_used_at: None,
    };
    totp.complete_enrollment_for_current_session(
        credential,
        "challenge",
        vec![],
        first.as_deref(),
        "enrolled",
    )
    .await?;
    assert_session_version(users, &owner.id, Some("enrolled")).await;

    totp.disable_for_current_session(&owner.id, first.as_deref(), "stale")
        .await
        .expect_err("an ended session must not disable TOTP");
    assert_session_version(users, &owner.id, Some("enrolled")).await;
    totp.disable_for_current_session(&owner.id, Some("enrolled"), "disabled")
        .await?;
    assert_session_version(users, &owner.id, Some("disabled")).await;

    for id in ["passkey-1", "passkey-2"] {
        webauthn
            .create_credential(WebauthnCredentialRecord {
                id: id.to_string(),
                user_id: owner.id.clone(),
                credential_id: id.to_string(),
                credential_json: "{}".to_string(),
                friendly_name: None,
                created_at: now.clone(),
                last_used_at: None,
            })
            .await?;
    }
    webauthn
        .delete_credential_preserving_login_route_for_current_session(
            "passkey-1",
            &owner.id,
            Some("disabled"),
            "deleted",
        )
        .await?;
    assert_session_version(users, &owner.id, Some("deleted")).await;
    webauthn
        .delete_credential_preserving_login_route_for_current_session(
            "passkey-2",
            &owner.id,
            Some("deleted"),
            "locked-out",
        )
        .await
        .expect_err("the last sign-in method must stay");
    assert_session_version(users, &owner.id, Some("deleted")).await;

    assert_session_version(users, &other.id, other_version.as_deref()).await;
    Ok(())
}

#[tokio::test]
async fn factor_changes_rotate_the_session_postgres() -> AppResult<()> {
    let Some(raw_url) = std::env::var("SCRYER_TEST_POSTGRES_URL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        eprintln!("skipping PostgreSQL factor session test; SCRYER_TEST_POSTGRES_URL is not set");
        return Ok(());
    };

    let admin_pool = sqlx::PgPool::connect(&raw_url)
        .await
        .map_err(|error| AppError::Repository(format!("failed to connect to postgres: {error}")))?;
    let schema = format!(
        "scryer_test_{}_{}",
        std::process::id(),
        Id::new().0.replace('-', "_")
    );
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin_pool)
        .await
        .map_err(|error| AppError::Repository(format!("failed to create schema: {error}")))?;

    let result = async {
        let mut url = url::Url::parse(&raw_url)
            .map_err(|error| AppError::Validation(format!("invalid postgres test URL: {error}")))?;
        url.query_pairs_mut()
            .append_pair("options", &format!("-csearch_path={schema}"));
        let services =
            crate::PostgresServices::new_with_mode(url.to_string(), crate::MigrationMode::Apply)
                .await?;
        let result = assert_factor_changes_rotate_the_session(
            &UserStore::new(services.datastore()),
            &crate::TotpStore::new(services.datastore(), services.encryption_key_state()),
            &crate::WebauthnStore::new(services.datastore()),
        )
        .await;
        services.pool().close().await;
        result
    }
    .await;

    let cleanup = sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin_pool)
        .await;
    admin_pool.close().await;
    cleanup.map_err(|error| AppError::Repository(format!("failed to drop schema: {error}")))?;
    result
}
