//! fork (P83): `importSeerrRequests` brings Seerr's request history onto the
//! titles the import put in the library. The Seerr pages are pinned in
//! `tests/fixtures/seerr/` (Seerr API v1 field names).

use super::*;
use async_graphql::Variables;
use scryer_application::MediaRequestRepository;
use scryer_domain::{ExternalAccountProvider, ExternalAccountStatus, UserExternalAccount};
use scryer_infrastructure_library::media::requests::MediaRequestStore;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const IMPORT: &str = r#"
mutation Import($input: ExternalImportConnectionInput!) {
  importSeerrRequests(input: $input) {
    imported
    skippedExisting
    unmatchedTitle
    requesterFallback
  }
}
"#;
const SEERR_KEY: &str = "seerr-fixture-key";

async fn schema_exec(ctx: &TestContext, variables: Value, user: &User) -> Value {
    let request = async_graphql::Request::new(IMPORT)
        .variables(Variables::from_json(variables))
        .data(user.clone());
    serde_json::to_value(ctx.schema.execute(request).await).expect("serialize gql response")
}

async fn seed_title(ctx: &TestContext, facet: MediaFacet, external_id: ExternalId) -> Title {
    let title = Title {
        id: Id::new().0,
        name: format!("Fixture {}", external_id.value),
        facet: facet.clone(),
        library_id: scryer_domain::default_library_id_for_facet(&facet),
        monitored: true,
        tags: vec![],
        canonical_tags: vec![],
        external_ids: vec![external_id],
        root_folder_id: scryer_domain::root_folder_id_for_path("/data/fixture"),
        created_by: None,
        created_at: Utc::now(),
        year: Some(2020),
        overview: None,
        poster_url: None,
        poster_source_url: None,
        background_url: None,
        background_source_url: None,
        sort_title: None,
        catalog_sort_key: String::new(),
        slug: None,
        imdb_id: None,
        runtime_minutes: None,
        popularity: None,
        content_status: None,
        language: None,
        first_aired: None,
        network: None,
        studio: None,
        country: None,
        aliases: vec![],
        tagged_aliases: vec![],
        metadata_language: None,
        metadata_fetched_at: None,
        min_availability: None,
        digital_release_date: None,
        movie_release_dates: None,
        folder_path: None,
    };
    ctx.titles.create(title).await.expect("seed title")
}

/// A viewer linked to Plex account 5001 through a verified link.
async fn seed_plex_viewer(ctx: &TestContext) -> User {
    let now = Utc::now();
    sqlx::query(
        "INSERT INTO media_server_connections (
             id, provider, display_name, base_url, enabled, login_enabled,
             linking_enabled, auto_add_enabled, default_app_permissions, created_at, updated_at
         ) VALUES ('plex-fixture', 'plex', 'Plex Fixture', 'https://plex.example.test', 1, 1, 1, 0, 0, ?, ?)",
    )
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(ctx.db.pool())
    .await
    .expect("insert Plex connection");
    let viewer = ctx
        .users
        .create(plain_user("fixture-local-viewer"))
        .await
        .expect("create viewer");
    scryer_application::UserExternalAccountRepository::create(
        &ctx.users,
        UserExternalAccount {
            id: Id::new().0,
            user_id: viewer.id.clone(),
            provider: ExternalAccountProvider::Plex,
            connection_id: "plex-fixture".into(),
            external_user_id: Some("5001".into()),
            username: "plex-side-name".into(),
            display_name: None,
            avatar_url: None,
            status: ExternalAccountStatus::Active,
            verified_at: Some(now),
            last_login_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .expect("link viewer to Plex");
    viewer
}

/// A user with no app permissions.
fn plain_user(username: &str) -> User {
    User {
        id: Id::new().0,
        username: username.to_string(),
        password_hash: None,
        password_change_required: false,
        account_kind: Default::default(),
        authorization: Default::default(),
    }
}

async fn count(ctx: &TestContext, table: &str) -> i64 {
    let sql = match table {
        "domain_events" => "SELECT COUNT(*) FROM domain_events",
        "lifecycle_claims" => "SELECT COUNT(*) FROM lifecycle_claims",
        "wanted_items" => "SELECT COUNT(*) FROM wanted_items",
        other => panic!("no count for {other}"),
    };
    sqlx::query_scalar(sql)
        .fetch_one(ctx.db.pool())
        .await
        .expect("count rows")
}

fn at(text: &str) -> chrono::DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

#[tokio::test]
async fn seerr_requests_land_on_library_titles_once_without_notifying_or_searching() {
    let ctx = TestContext::new().await;
    let seerr = MockServer::start().await;
    for (skip, page) in [
        ("0", "seerr/request-page-1.json"),
        ("3", "seerr/request-page-2.json"),
    ] {
        Mock::given(method("GET"))
            .and(path("/api/v1/request"))
            .and(query_param("skip", skip))
            .and(header("X-Api-Key", SEERR_KEY))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_string(load_fixture(page)),
            )
            .mount(&seerr)
            .await;
    }
    let admin = ctx
        .users
        .create(User::new_admin("fixture-admin"))
        .await
        .expect("create admin");
    let viewer = seed_plex_viewer(&ctx).await;
    let movie = seed_title(
        &ctx,
        MediaFacet::Movie,
        ExternalId::with_kind("tmdb", "movie", "700001"),
    )
    .await;
    let series = seed_title(
        &ctx,
        MediaFacet::Series,
        ExternalId::with_kind("tvdb", "series", "800001"),
    )
    .await;
    let declined = seed_title(
        &ctx,
        MediaFacet::Movie,
        ExternalId::with_kind("tmdb", "movie", "700003"),
    )
    .await;
    let events_before = count(&ctx, "domain_events").await;
    let variables = json!({ "input": { "baseUrl": seerr.uri(), "apiKey": SEERR_KEY } });

    let body = schema_exec(&ctx, variables.clone(), &admin).await;
    assert_eq!(
        body["data"]["importSeerrRequests"],
        json!({ "imported": 2, "skippedExisting": 0, "unmatchedTitle": 1, "requesterFallback": 1 }),
        "{body}"
    );

    // The rule input: `requested` is key presence in this map.
    let requests = MediaRequestStore::new(ctx.db.datastore());
    let by_title = requests
        .requester_user_ids_by_title_ids(&[
            movie.id.clone(),
            series.id.clone(),
            declined.id.clone(),
        ])
        .await
        .expect("requester lookup");
    assert_eq!(by_title.get(&movie.id), Some(&vec![admin.id.clone()]));
    assert_eq!(by_title.get(&series.id), Some(&vec![viewer.id.clone()]));
    assert!(
        !by_title.contains_key(&declined.id),
        "a declined Seerr request never makes a title requested: {by_title:?}"
    );
    let stored = requests
        .list(Default::default())
        .await
        .expect("list requests");
    let movie_request = stored
        .iter()
        .find(|request| request.created_title_id.as_deref() == Some(movie.id.as_str()))
        .expect("movie request");
    assert_eq!(movie_request.created_at, at("2021-01-01T00:00:00Z"));
    assert_eq!(movie_request.resolved_at, Some(at("2021-01-03T00:00:00Z")));

    assert_eq!(
        count(&ctx, "domain_events").await,
        events_before,
        "no event, so no notification"
    );
    assert_eq!(count(&ctx, "lifecycle_claims").await, 0, "no lease claim");
    assert_eq!(count(&ctx, "wanted_items").await, 0, "no search queued");
    assert!(
        ctx.nzbgeek_server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty(),
        "no indexer search"
    );

    let again = schema_exec(&ctx, variables, &admin).await;
    assert_eq!(
        again["data"]["importSeerrRequests"],
        json!({ "imported": 0, "skippedExisting": 2, "unmatchedTitle": 1, "requesterFallback": 1 }),
        "{again}"
    );
    assert_eq!(stored.len(), 2);
    assert_eq!(
        requests
            .list(Default::default())
            .await
            .expect("list requests")
            .len(),
        2
    );
}

#[tokio::test]
async fn importing_seerr_requests_needs_system_settings_and_hides_the_key() {
    let ctx = TestContext::new().await;
    let viewer = ctx
        .users
        .create(plain_user("fixture-viewer"))
        .await
        .expect("create viewer");
    let variables = json!({ "input": { "baseUrl": "http://127.0.0.1:9", "apiKey": SEERR_KEY } });
    let refused = schema_exec(&ctx, variables.clone(), &viewer).await;
    assert!(refused["errors"].is_array(), "{refused}");

    let admin = ctx
        .users
        .create(User::new_admin("fixture-admin"))
        .await
        .expect("create admin");
    let failed = schema_exec(&ctx, variables, &admin).await;
    assert!(failed["errors"].is_array(), "{failed}");
    assert!(
        !failed.to_string().contains(SEERR_KEY),
        "the key stays out of errors: {failed}"
    );
}
