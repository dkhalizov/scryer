//! P156, D180: changing a login factor ends every other session of the user.

use super::*;
use scryer_interface::context::AuthlessDefaultSession;

const CLIENT_ID: &str = "generic-native";
const REDIRECT_URI: &str = "http://127.0.0.1:45871/callback";
const CODE_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CODE_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

const TOTP_DISABLE: &str = r#"mutation($code: String!) {
    totpDisable(input: { code: $code }) { enabled recoveryCodesRemaining login { token } }
}"#;
const DELETE_PASSKEY: &str = r#"mutation($id: ID!) {
    deleteMyPasskey(id: $id) { id login { token } }
}"#;

async fn context_with_passkeys() -> TestContext {
    let mut ctx = TestContext::new().await;
    let origin = url::Url::parse("https://scryer.test").expect("valid WebAuthn origin");
    let webauthn = webauthn_rs::WebauthnBuilder::new("scryer.test", &origin)
        .expect("valid WebAuthn builder")
        .build()
        .expect("valid WebAuthn runtime");
    ctx.app.webauthn = scryer_application::RuntimeFeature::enabled(std::sync::Arc::new(webauthn));
    ctx.schema = scryer_interface::context::build_schema(ctx.app.clone(), ctx.auth_runtime.clone());
    ctx.auth_runtime.apply_saved_security_settings(true, false);
    ctx
}

async fn passkey_ids(ctx: &TestContext, user: &User) -> Vec<String> {
    WebauthnStore::new(ctx.db.datastore())
        .list_credentials_for_user(&user.id)
        .await
        .expect("list passkeys")
        .into_iter()
        .map(|passkey| passkey.id)
        .collect()
}

async fn oauth_refresh_token(ctx: &TestContext, user: &User) -> String {
    let auth_session_version = ctx
        .users
        .auth_session_version(&user.id)
        .await
        .expect("load session version");
    let code = ctx
        .app
        .create_oauth_authorization_code(
            user,
            CLIENT_ID,
            REDIRECT_URI,
            scryer_application::OAUTH_LIBRARY_SCOPE,
            CODE_CHALLENGE,
            "S256",
            scryer_application::OAuthAuthorizationSource::Authenticated,
            auth_session_version.as_deref(),
        )
        .await
        .expect("create authorization code");
    ctx.app
        .exchange_oauth_authorization_code(CLIENT_ID, &code.code, REDIRECT_URI, CODE_VERIFIER, true)
        .await
        .expect("exchange authorization code")
        .refresh_token
}

async fn security_action_verified_until(ctx: &TestContext, token: &str) -> Option<i64> {
    let (_user, claims) = ctx
        .app
        .authenticate_token_with_claims(token)
        .await
        .expect("a current session");
    claims.security_action_verified_until
}

/// Changes a factor in the browser that holds `token`, checks that everything
/// else the user had signed in is refused, and returns the answered token.
async fn change_factor(
    ctx: &TestContext,
    user: &User,
    token: &str,
    field: &str,
    mutation: &str,
    variables: Value,
) -> String {
    let second_session = ctx
        .app
        .issue_access_token(user)
        .await
        .expect("sign in a second browser");
    let refresh_token = oauth_refresh_token(ctx, user).await;
    let verified_until = security_action_verified_until(ctx, token).await;
    let connections = ctx.auth_runtime.snapshot().epoch;

    let body = gql_with_token(ctx, mutation, variables, token).await;
    assert_no_errors(&body);
    let new_token = body["data"][field]["login"]["token"]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must answer with a new session: {body}"))
        .to_string();

    assert_eq!(
        security_action_verified_until(ctx, &new_token).await,
        verified_until,
        "{field} is no proof of identity: it must not renew the verified time"
    );
    assert!(
        ctx.auth_runtime.snapshot().epoch > connections,
        "{field} must end the open connections"
    );
    for ended in [token, &second_session] {
        assert!(
            ctx.app.authenticate_token(ended).await.is_err(),
            "{field} must end the sessions issued before it"
        );
    }
    let refused = ctx
        .app
        .refresh_oauth_token(CLIENT_ID, &refresh_token, true)
        .await
        .err()
        .unwrap_or_else(|| panic!("{field} must end the OAuth refresh grants"));
    assert!(
        refused.to_string().contains("refresh token is revoked"),
        "{field} must revoke the grant itself: {refused}"
    );

    let me = gql_with_token(ctx, "{ me { username } }", json!({}), &new_token).await;
    assert_no_errors(&me);
    assert_eq!(me["data"]["me"]["username"], user.username, "{field}");
    new_token
}

#[tokio::test]
async fn every_factor_change_ends_the_other_sessions_of_that_user_only() {
    let ctx = context_with_passkeys().await;
    let admin = ctx.app.find_or_create_default_user().await.unwrap();
    let owner = ctx
        .app
        .set_initial_own_password(&admin, "admin-pass1".to_string())
        .await
        .expect("set initial password");
    let bystander = ctx
        .app
        .create_user(
            &admin,
            "factor_bystander".to_string(),
            "s3cr3t!!".to_string(),
            AppPermissionMask::NONE,
            vec![],
        )
        .await
        .expect("create bystander");
    let bystander_session = ctx.app.issue_access_token(&bystander).await.unwrap();
    let bystander_refresh_token = oauth_refresh_token(&ctx, &bystander).await;
    seed_test_passkey(&ctx, &owner.id, "factor-sessions-passkey").await;

    let auth_session_version = ctx.users.auth_session_version(&owner.id).await.unwrap();
    // Verified a while ago: a renewed window would end later than this one.
    let token = ctx
        .app
        .issue_access_token_with_mfa_and_persistence_at_auth_session_version(
            &owner,
            None,
            None,
            Some(Utc::now() + chrono::Duration::minutes(3)),
            false,
            &auth_session_version,
        )
        .await
        .unwrap();
    let start = gql_with_token(
        &ctx,
        "mutation { totpEnrollmentStart { challengeId secretBase32 } }",
        json!({}),
        &token,
    )
    .await;
    assert_no_errors(&start);
    let start = &start["data"]["totpEnrollmentStart"];
    let secret = start["secretBase32"].as_str().expect("TOTP secret");

    let token = change_factor(
        &ctx,
        &owner,
        &token,
        "totpEnrollmentComplete",
        r#"mutation($input: TotpEnrollmentCompleteInput!) {
            totpEnrollmentComplete(input: $input) { recoveryCodes login { token } }
        }"#,
        json!({ "input": { "challengeId": start["challengeId"], "code": test_totp_code(secret) } }),
    )
    .await;
    let token = change_factor(
        &ctx,
        &owner,
        &token,
        "totpDisable",
        TOTP_DISABLE,
        json!({ "code": test_totp_code_for_step_offset(secret, 1) }),
    )
    .await;
    let passkey_id = passkey_ids(&ctx, &owner).await.remove(0);
    change_factor(
        &ctx,
        &owner,
        &token,
        "deleteMyPasskey",
        DELETE_PASSKEY,
        json!({ "id": passkey_id }),
    )
    .await;

    ctx.app
        .authenticate_token(&bystander_session)
        .await
        .expect("another user's session must stay valid");
    ctx.app
        .refresh_oauth_token(CLIENT_ID, &bystander_refresh_token, true)
        .await
        .expect("another user's OAuth grant must stay valid");
}

#[tokio::test]
async fn refusing_to_delete_the_last_sign_in_method_ends_no_session() {
    let ctx = context_with_passkeys().await;
    // No password and no linked account.
    let user = UserRepository::create(&ctx.users, manage_users_actor("passkey_only"))
        .await
        .expect("create passkey-only user");
    seed_test_passkey(&ctx, &user.id, "only-passkey").await;
    let passkeys = passkey_ids(&ctx, &user).await;
    let token = ctx.app.issue_access_token(&user).await.unwrap();

    let body = gql_with_token(&ctx, DELETE_PASSKEY, json!({ "id": passkeys[0] }), &token).await;

    assert_eq!(
        body["errors"][0]["extensions"]["reason"], "IDENTITY_LAST_SIGN_IN_METHOD_REQUIRED",
        "{body}"
    );
    assert_eq!(passkey_ids(&ctx, &user).await, passkeys);
    ctx.app
        .authenticate_token(&token)
        .await
        .expect("a refused deletion must not end the session");
}

#[tokio::test]
async fn a_factor_change_without_a_new_session_stands_and_the_user_signs_in_again() {
    let ctx = TestContext::new().await;
    let (admin, token, totp_code) =
        enable_form_login_with_config_step_up(&ctx, "admin", "admin-pass1").await;
    let set_session_days = async |days: &str| {
        ctx.settings_store
            .upsert_setting_value(
                "system",
                "auth.session_duration_days",
                None,
                days,
                "test",
                None,
            )
            .await
            .expect("set session duration");
    };

    // No token can be issued while the stored duration is out of range.
    set_session_days("0").await;
    let body = gql_with_token(&ctx, TOTP_DISABLE, json!({ "code": totp_code }), &token).await;
    assert_no_errors(&body);
    assert_eq!(
        body["data"]["totpDisable"],
        json!({ "enabled": false, "recoveryCodesRemaining": 0, "login": null })
    );
    assert!(!ctx.app.totp_status(&admin).await.unwrap().enabled);
    assert!(ctx.app.authenticate_token(&token).await.is_err());

    set_session_days("3").await;
    let login = gql(
        &ctx,
        r#"mutation { login(input: { username: "admin", password: "admin-pass1" }) { token } }"#,
        json!({}),
    )
    .await;
    assert_no_errors(&login);
    ctx.app
        .authenticate_token(login["data"]["login"]["token"].as_str().unwrap())
        .await
        .expect("the password signs in again");
}

#[tokio::test]
async fn a_factor_change_without_a_browser_session_answers_no_session() {
    let ctx = TestContext::new().await;
    let admin = ctx.app.find_or_create_default_user().await.unwrap();
    let (code, _recovery_code) = enroll_totp_for_test_credentials(&ctx, &admin).await;

    let response = ctx
        .schema
        .execute(
            async_graphql::Request::new(TOTP_DISABLE)
                .variables(async_graphql::Variables::from_json(json!({ "code": code })))
                .data(admin)
                .data(AuthlessDefaultSession),
        )
        .await;

    let body = serde_json::to_value(response).expect("serialize GraphQL response");
    assert_no_errors(&body);
    assert_eq!(body["data"]["totpDisable"]["enabled"], false);
    assert!(body["data"]["totpDisable"]["login"].is_null(), "{body}");
}
