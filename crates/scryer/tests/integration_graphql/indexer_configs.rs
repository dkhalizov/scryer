use super::*;

const CREATE_INDEXER: &str = r#"mutation($input: CreateIndexerConfigInput!) {
    createIndexerConfig(input: $input) { id maxQueriesPerMinute }
}"#;

const UPDATE_INDEXER: &str = r#"mutation($input: UpdateIndexerConfigInput!) {
    updateIndexerConfig(input: $input) { id name maxQueriesPerMinute }
}"#;

const READ_INDEXERS: &str = r#"query { indexers { id name maxQueriesPerMinute } }"#;

fn create_input(max_queries_per_minute: Value) -> Value {
    json!({
        "input": {
            "name": "Synthetic Budget Indexer",
            "providerType": "newznab",
            "isEnabled": false,
            "maxQueriesPerMinute": max_queries_per_minute,
            "config": [
                { "key": "base_url", "stringValue": "https://indexer.example.test" },
                { "key": "api_key", "stringValue": "synthetic-api-key" }
            ]
        }
    })
}

async fn stored_budget(ctx: &TestContext, id: &str) -> Value {
    let body = gql(ctx, READ_INDEXERS, json!({})).await;
    assert_no_errors(&body);
    body["data"]["indexers"]
        .as_array()
        .expect("indexers array")
        .iter()
        .find(|indexer| indexer["id"] == id)
        .unwrap_or_else(|| panic!("indexer {id} should be listed: {body}"))["maxQueriesPerMinute"]
        .clone()
}

#[tokio::test]
async fn graphql_indexer_query_budget_is_set_preserved_and_cleared() {
    let ctx = TestContext::new().await;
    seed_typed_settings_definitions(&ctx).await;

    let created = gql(&ctx, CREATE_INDEXER, create_input(json!(20))).await;
    assert_no_errors(&created);
    assert_eq!(
        created["data"]["createIndexerConfig"]["maxQueriesPerMinute"],
        20
    );
    let id = created["data"]["createIndexerConfig"]["id"]
        .as_str()
        .expect("created indexer id")
        .to_string();
    assert_eq!(stored_budget(&ctx, &id).await, 20);

    let replaced = gql(
        &ctx,
        UPDATE_INDEXER,
        json!({ "input": { "id": id, "maxQueriesPerMinute": 45 } }),
    )
    .await;
    assert_no_errors(&replaced);
    assert_eq!(
        replaced["data"]["updateIndexerConfig"]["maxQueriesPerMinute"],
        45
    );
    assert_eq!(stored_budget(&ctx, &id).await, 45);

    let renamed = gql(
        &ctx,
        UPDATE_INDEXER,
        json!({ "input": { "id": id, "name": "Renamed Budget Indexer" } }),
    )
    .await;
    assert_no_errors(&renamed);
    assert_eq!(
        renamed["data"]["updateIndexerConfig"]["maxQueriesPerMinute"], 45,
        "omitting the budget preserves it"
    );

    let cleared = gql(
        &ctx,
        UPDATE_INDEXER,
        json!({ "input": { "id": id, "maxQueriesPerMinute": null } }),
    )
    .await;
    assert_no_errors(&cleared);
    assert_eq!(
        cleared["data"]["updateIndexerConfig"]["maxQueriesPerMinute"],
        Value::Null
    );
    assert_eq!(stored_budget(&ctx, &id).await, Value::Null);
}

#[tokio::test]
async fn setup_status_reports_configured_integrations_like_the_lists() {
    const SETUP_STATUS: &str =
        r#"query { setupStatus { setupComplete hasDownloadClients hasIndexers } }"#;
    let ctx = TestContext::new().await;
    seed_typed_settings_definitions(&ctx).await;

    let before = gql(&ctx, SETUP_STATUS, json!({})).await;
    assert_no_errors(&before);
    assert_eq!(before["data"]["setupStatus"]["hasIndexers"], false);
    assert_eq!(before["data"]["setupStatus"]["hasDownloadClients"], false);

    let shell_only = gql(
        &ctx,
        r#"query { setupStatus { setupComplete } }"#,
        json!({}),
    )
    .await;
    assert_no_errors(&shell_only);
    assert_eq!(
        shell_only["data"]["setupStatus"]["setupComplete"],
        before["data"]["setupStatus"]["setupComplete"]
    );

    let created = gql(&ctx, CREATE_INDEXER, create_input(Value::Null)).await;
    assert_no_errors(&created);

    let after = gql(&ctx, SETUP_STATUS, json!({})).await;
    assert_no_errors(&after);
    assert_eq!(after["data"]["setupStatus"]["hasIndexers"], true);
    assert_eq!(after["data"]["setupStatus"]["hasDownloadClients"], false);
}

#[tokio::test]
async fn graphql_indexer_query_budget_rejects_zero() {
    let ctx = TestContext::new().await;
    seed_typed_settings_definitions(&ctx).await;

    let refused_create = gql(&ctx, CREATE_INDEXER, create_input(json!(0))).await;
    let (message, _) = first_graphql_error_message_and_code(&refused_create);
    assert!(
        message.contains("max queries per minute"),
        "unexpected error: {refused_create}"
    );
    let listed = gql(&ctx, READ_INDEXERS, json!({})).await;
    assert_no_errors(&listed);
    assert!(
        !listed["data"]["indexers"]
            .as_array()
            .expect("indexers array")
            .iter()
            .any(|indexer| indexer["name"] == "Synthetic Budget Indexer"),
        "nothing was created: {listed}"
    );

    let created = gql(&ctx, CREATE_INDEXER, create_input(Value::Null)).await;
    assert_no_errors(&created);
    let id = created["data"]["createIndexerConfig"]["id"]
        .as_str()
        .expect("created indexer id")
        .to_string();
    let refused_update = gql(
        &ctx,
        UPDATE_INDEXER,
        json!({ "input": { "id": id, "maxQueriesPerMinute": 0 } }),
    )
    .await;
    let (message, _) = first_graphql_error_message_and_code(&refused_update);
    assert!(
        message.contains("max queries per minute"),
        "unexpected error: {refused_update}"
    );
    assert_eq!(stored_budget(&ctx, &id).await, Value::Null);
}

/// fork (P139): the failure backoff is stored apart from the config, and the
/// list has to show it.
#[tokio::test]
async fn graphql_indexers_report_the_stored_failure_backoff() {
    let ctx = TestContext::new().await;
    seed_typed_settings_definitions(&ctx).await;
    let created = gql(&ctx, CREATE_INDEXER, create_input(Value::Null)).await;
    assert_no_errors(&created);
    let id = created["data"]["createIndexerConfig"]["id"]
        .as_str()
        .expect("created indexer id");
    let disabled_until = async || {
        let body = gql(&ctx, "{ indexers { id disabledUntil } }", json!({})).await;
        assert_no_errors(&body);
        body["data"]["indexers"]
            .as_array()
            .expect("indexers array")
            .iter()
            .find(|indexer| indexer["id"] == id)
            .expect("created indexer")["disabledUntil"]
            .as_str()
            .map(|at| DateTime::parse_from_rfc3339(at).expect("timestamp"))
    };
    assert_eq!(disabled_until().await, None);

    for (config, backoff, shown) in [
        (None, "2099-01-01T00:00:00Z", "2099-01-01T00:00:00Z"),
        (
            Some("2099-02-01T00:00:00Z"),
            "2099-01-01T00:00:00Z",
            "2099-02-01T00:00:00Z",
        ),
    ] {
        sqlx::query("UPDATE indexers SET disabled_until = ? WHERE id = ?")
            .bind(config)
            .bind(id)
            .execute(ctx.db.pool())
            .await
            .expect("set config value");
        sqlx::query(
            "INSERT OR REPLACE INTO indexer_system_backoffs (indexer_id, disabled_until) VALUES (?, ?)",
        )
        .bind(id)
        .bind(backoff)
        .execute(ctx.db.pool())
        .await
        .expect("store backoff");
        assert_eq!(
            disabled_until().await,
            Some(DateTime::parse_from_rfc3339(shown).expect("timestamp"))
        );
    }
}
