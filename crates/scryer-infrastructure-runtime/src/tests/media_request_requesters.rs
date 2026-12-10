//! Round-trips for the batched requester lookup the maintenance `requested`
//! facts read (RFC 137 section 8).
//!
//! The invariant under test is that a title is a key in the result exactly when
//! a media request created it: the facts builder reads key presence, not list
//! length, so a title that slipped out of the map would silently become "not
//! requested" rather than unknown.

use super::*;
use scryer_application::{
    MediaRequestRepository, MediaRequestResolution, NewMediaRequest, UserRepository,
};
use scryer_domain::{DomainEventActorKind, MediaRequestStatus, User};

pub(super) fn request_store(services: &SqliteServices) -> crate::MediaRequestStore {
    crate::MediaRequestStore::new(services.datastore())
}

pub(super) async fn seed_user(services: &SqliteServices, id: &str) {
    UserRepository::create(
        &user_store(services),
        User {
            id: id.to_string(),
            username: id.to_string(),
            password_hash: None,
            password_change_required: false,
            account_kind: Default::default(),
            authorization: Default::default(),
        },
    )
    .await
    .expect("seed user");
}

pub(super) async fn seed_library(services: &SqliteServices, id: &str) {
    sqlx::query(
        "INSERT INTO libraries
            (id, facet, name, slug, is_default, created_at, updated_at)
         VALUES (?, ?, ?, ?, 0, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)",
    )
    .bind(id)
    .bind(MediaFacet::Movie.as_str())
    .bind(id)
    .bind(id)
    .execute(services.pool())
    .await
    .expect("seed library");
}

pub(super) async fn seed_title(services: &SqliteServices, id: &str) {
    TitleRepository::create(&title_store(services), make_test_title(id, None))
        .await
        .expect("seed title");
}

pub(super) fn request_event(request_id: &str) -> NewDomainEvent {
    NewDomainEvent {
        event_id: Id::new().0,
        occurred_at: Utc::now(),
        actor_kind: DomainEventActorKind::System,
        actor_user_id: None,
        actor_display_name: "System".to_string(),
        title_id: None,
        facet: Some(MediaFacet::Movie),
        correlation_id: None,
        causation_id: None,
        schema_version: 1,
        stream: DomainEventStream::Global,
        payload: DomainEventPayload::MediaRequestSubmitted(
            scryer_domain::MediaRequestSubmittedEventData {
                requested_lease_days: None,
                request_id: request_id.to_string(),
                library_id: "library-1".to_string(),
                facet: MediaFacet::Movie,
                title_name: format!("Request {request_id}"),
                external_ids: Vec::new(),
                poster_url: None,
                year: None,
                requested_quality_profile_id: None,
                requested_quality_profile_name: None,
                requested_monitor_type: None,
            },
        ),
    }
}

pub(super) fn new_request(id: &str, library_id: &str, submitter: &str) -> NewMediaRequest {
    NewMediaRequest {
        rating_summary: scryer_domain::TitleRatingSummary::default(),
        background_url: None,
        requested_monitor_selection: None,
        id: id.to_string(),
        library_id: library_id.to_string(),
        facet: MediaFacet::Movie,
        identity_fingerprint: format!("fingerprint-{id}"),
        title: format!("Request {id}"),
        sort_title: None,
        slug: None,
        poster_url: None,
        year: None,
        overview: None,
        runtime_minutes: None,
        language: None,
        content_status: None,
        requested_quality_profile_id: None,
        requested_quality_profile_name: None,
        requested_monitor_type: None,
        requested_lease_days: None,
        metadata_snapshot_json: "{}".to_string(),
        external_ids: Vec::new(),
        created_by_user_id: submitter.to_string(),
        origin: Default::default(),
    }
}

pub(super) fn user(id: &str) -> User {
    User {
        id: id.to_string(),
        username: id.to_string(),
        password_hash: None,
        password_change_required: false,
        account_kind: Default::default(),
        authorization: Default::default(),
    }
}

/// A person who seconds an existing request. The store's own `submit` only ever
/// records the submitter, so the extra row is written directly.
async fn second_request(services: &SqliteServices, request_id: &str, user_id: &str, offset: i64) {
    sqlx::query(
        "INSERT INTO media_request_requesters (request_id, user_id, requested_at)
         VALUES (?, ?, ?)",
    )
    .bind(request_id)
    .bind(user_id)
    .bind((Utc::now() + chrono::Duration::seconds(offset)).to_rfc3339())
    .execute(services.pool())
    .await
    .expect("second the request");
}

async fn approve_onto_title(services: &SqliteServices, request_id: &str, title_id: &str) {
    request_store(services)
        .resolve_pending(
            request_id,
            MediaRequestResolution {
                status: MediaRequestStatus::Approved,
                resolved_by_user_id: Some("resolver".to_string()),
                resolved_at: Utc::now(),
                created_title_id: Some(title_id.to_string()),
                approved_quality_profile_id: None,
                approved_quality_profile_name: None,
                approved_lease_days: None,
                decision_id: None,
                decided_by_rule_set_ids: Vec::new(),
                policy_tags: Vec::new(),
                event: request_event(request_id),
            },
        )
        .await
        .expect("approve request");
}

#[tokio::test]
async fn requester_ids_union_every_request_that_created_the_title() {
    let (services, db) = temp_services("scryer_media_request_requesters").await;
    seed_library(&services, "library-1").await;
    for id in ["user-a", "user-b", "user-c", "resolver"] {
        seed_user(&services, id).await;
    }
    for id in ["title-requested", "title-pending", "title-untouched"] {
        seed_title(&services, id).await;
    }
    let store = request_store(&services);

    // Two separate requests end up creating the same title, and the people on
    // them overlap: the union has to dedupe across requests, not just within.
    store
        .submit(
            new_request("request-1", "library-1", "user-a"),
            &user("user-a"),
            request_event("request-1"),
        )
        .await
        .expect("submit the first request");
    second_request(&services, "request-1", "user-b", 30).await;
    approve_onto_title(&services, "request-1", "title-requested").await;

    store
        .submit(
            new_request("request-2", "library-1", "user-c"),
            &user("user-c"),
            request_event("request-2"),
        )
        .await
        .expect("submit the second request");
    second_request(&services, "request-2", "user-a", 60).await;
    approve_onto_title(&services, "request-2", "title-requested").await;

    // A request nobody approved created no title, so it must not make its
    // subject look requested.
    store
        .submit(
            new_request("request-3", "library-1", "user-b"),
            &user("user-b"),
            request_event("request-3"),
        )
        .await
        .expect("submit the pending request");

    let by_title = store
        .requester_user_ids_by_title_ids(&[
            "title-requested".to_string(),
            "title-pending".to_string(),
            "title-untouched".to_string(),
        ])
        .await
        .expect("batch requester lookup");

    assert_eq!(
        by_title.keys().collect::<Vec<_>>(),
        vec![&"title-requested".to_string()],
        "only a title a request actually created may appear: {by_title:?}"
    );
    let requesters = &by_title["title-requested"];
    assert_eq!(
        requesters.len(),
        3,
        "user-a appears on both requests and must be listed once: {requesters:?}"
    );
    assert_eq!(
        requesters.iter().collect::<std::collections::HashSet<_>>(),
        [
            "user-a".to_string(),
            "user-b".to_string(),
            "user-c".to_string()
        ]
        .iter()
        .collect::<std::collections::HashSet<_>>()
    );
    assert_eq!(
        requesters[0], "user-a",
        "the earliest request's submitter comes first: {requesters:?}"
    );

    // Stable across calls: the facts document is compared between runs, so an
    // order that drifts would look like a changed fact.
    let again = store
        .requester_user_ids_by_title_ids(&["title-requested".to_string()])
        .await
        .expect("second lookup");
    assert_eq!(&again["title-requested"], requesters);

    let empty = store
        .requester_user_ids_by_title_ids(&[])
        .await
        .expect("empty lookup");
    assert!(empty.is_empty());

    let _ = std::fs::remove_file(db);
}

#[tokio::test]
async fn requester_avatar_ties_resolve_to_the_lowest_account_id() {
    let (services, db) = temp_services("scryer_media_request_avatar_tie").await;
    seed_library(&services, "library-1").await;
    seed_user(&services, "user-a").await;
    let store = request_store(&services);
    store
        .submit(
            new_request("request-1", "library-1", "user-a"),
            &user("user-a"),
            request_event("request-1"),
        )
        .await
        .expect("submit the request");

    // Two linked accounts stamped with the same instant; the connection rows
    // are irrelevant to the avatar choice, so the foreign key is waived here.
    let mut conn = services.pool().acquire().await.expect("connection");
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await
        .expect("waive foreign keys");
    for (id, provider, avatar) in [
        (
            "account-b",
            "plex",
            "https://avatars.example.test/ashgrove.png",
        ),
        (
            "account-a",
            "jellyfin",
            "https://avatars.example.test/emberfall.png",
        ),
    ] {
        sqlx::query(
            "INSERT INTO user_external_accounts
                (id, user_id, provider, connection_id, username, avatar_url, status,
                 verified_at, last_login_at, created_at, updated_at)
             VALUES (?, 'user-a', ?, ?, 'user-a', ?, 'active',
                     '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z',
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(id)
        .bind(provider)
        .bind(format!("connection-{provider}"))
        .bind(avatar)
        .execute(&mut *conn)
        .await
        .expect("seed linked account");
    }
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await
        .expect("restore foreign keys");
    drop(conn);

    let expected = Some("https://avatars.example.test/emberfall.png".to_string());
    let single = store
        .get("request-1")
        .await
        .expect("read the request")
        .expect("the request exists");
    assert_eq!(single.requesters[0].avatar_url, expected);
    let listed = store
        .list(scryer_application::MediaRequestQuery::default())
        .await
        .expect("list requests");
    assert_eq!(listed[0].requesters[0].avatar_url, expected);

    let _ = std::fs::remove_file(db);
}

#[tokio::test]
async fn a_request_keeps_the_list_it_came_from() {
    let (services, db) = temp_services("scryer_media_request_origin").await;
    seed_library(&services, "library-1").await;
    seed_user(&services, "user-a").await;
    let store = request_store(&services);

    let mut from_list = new_request("request-list", "library-1", "user-a");
    from_list.origin = scryer_domain::MediaRequestOrigin::PublicList {
        subscription_id: "public-list-one".to_string(),
    };
    store
        .submit(from_list, &user("user-a"), request_event("request-list"))
        .await
        .expect("submit the list request");
    store
        .submit(
            new_request("request-manual", "library-1", "user-a"),
            &user("user-a"),
            request_event("request-manual"),
        )
        .await
        .expect("submit the manual request");

    let from_list = store
        .get("request-list")
        .await
        .expect("read the list request")
        .expect("the list request exists");
    assert_eq!(
        from_list.origin,
        scryer_domain::MediaRequestOrigin::PublicList {
            subscription_id: "public-list-one".to_string()
        }
    );
    let manual = store
        .get("request-manual")
        .await
        .expect("read the manual request")
        .expect("the manual request exists");
    assert_eq!(manual.origin, scryer_domain::MediaRequestOrigin::Manual);

    let _ = std::fs::remove_file(db);
}

// fork (P69 review): a request approved as a season top-up links the title
// but did not create it. A hand-added title it tops up gets no requesters and
// no request origin; on a title a request created, its submitter joins the
// requesters and the origin stays the creator's.
#[tokio::test]
async fn a_season_top_up_is_not_the_title_creator() {
    let (services, db) = temp_services("scryer_media_request_top_up_creator").await;
    seed_library(&services, "library-1").await;
    for id in ["user-a", "user-b", "resolver"] {
        seed_user(&services, id).await;
    }
    for id in ["title-hand-added", "title-requested"] {
        seed_title(&services, id).await;
    }
    let store = request_store(&services);
    let top_up_onto_title = |request_id: &'static str, title_id: &'static str| {
        let store = request_store(&services);
        async move {
            let resolved = store
                .resolve_pending_top_up(
                    request_id,
                    MediaRequestResolution {
                        status: MediaRequestStatus::Approved,
                        resolved_by_user_id: Some("resolver".to_string()),
                        resolved_at: Utc::now(),
                        created_title_id: Some(title_id.to_string()),
                        approved_quality_profile_id: None,
                        approved_quality_profile_name: None,
                        approved_lease_days: None,
                        decision_id: None,
                        decided_by_rule_set_ids: Vec::new(),
                        policy_tags: Vec::new(),
                        event: request_event(request_id),
                    },
                )
                .await
                .expect("approve the top-up");
            assert_eq!(resolved.updated, 1);
        }
    };
    for (id, submitter) in [
        ("request-top-up", "user-a"),
        ("request-created", "user-a"),
        ("request-second", "user-b"),
    ] {
        store
            .submit(
                new_request(id, "library-1", submitter),
                &user(submitter),
                request_event(id),
            )
            .await
            .expect("submit the request");
    }
    top_up_onto_title("request-top-up", "title-hand-added").await;
    approve_onto_title(&services, "request-created", "title-requested").await;
    top_up_onto_title("request-second", "title-requested").await;

    let titles = [
        "title-hand-added".to_string(),
        "title-requested".to_string(),
    ];
    let requesters = store
        .requester_user_ids_by_title_ids(&titles)
        .await
        .expect("batch requester lookup");
    assert_eq!(
        requesters.keys().collect::<Vec<_>>(),
        vec![&"title-requested".to_string()],
        "a top-up alone makes no title requested: {requesters:?}"
    );
    assert_eq!(
        requesters["title-requested"],
        ["user-a".to_string(), "user-b".to_string()]
    );
    let origins = store
        .request_origins_by_title_ids(&titles)
        .await
        .expect("batch origin lookup");
    assert_eq!(
        origins.keys().collect::<Vec<_>>(),
        vec![&"title-requested".to_string()],
        "a top-up is no title's origin: {origins:?}"
    );

    let _ = std::fs::remove_file(db);
}

// fork (P83): a Seerr request lands approved with its own dates and people,
// makes the title read as requested, writes no claim or event, and a second
// import of the same title writes nothing.
#[tokio::test]
async fn an_imported_request_keeps_its_dates_and_is_imported_once() {
    let (services, db) = temp_services("scryer_media_request_import").await;
    seed_library(&services, "library-1").await;
    for id in ["user-a", "user-b"] {
        seed_user(&services, id).await;
    }
    seed_title(&services, "title-imported").await;
    let store = request_store(&services);
    let created_at = chrono::DateTime::parse_from_rfc3339("2021-03-04T05:06:07Z")
        .unwrap()
        .with_timezone(&Utc);
    let resolved_at = created_at + chrono::Duration::days(2);
    let joined_at = created_at + chrono::Duration::days(1);
    let events_before = domain_event_count(&services).await;

    let imported = scryer_application::ImportedMediaRequest {
        request: new_request("request-imported", "library-1", "user-a"),
        title_id: "title-imported".to_string(),
        created_at,
        resolved_at,
        requesters: vec![
            ("user-a".to_string(), created_at),
            ("user-b".to_string(), joined_at),
        ],
    };
    assert!(
        store
            .import_completed_request(imported.clone())
            .await
            .expect("import the request"),
        "the first import writes the row"
    );

    let stored = store
        .get("request-imported")
        .await
        .expect("read the request")
        .expect("the request exists");
    assert_eq!(stored.status, MediaRequestStatus::Approved);
    assert_eq!(stored.created_title_id.as_deref(), Some("title-imported"));
    assert_eq!(stored.created_at, created_at);
    assert_eq!(stored.resolved_at, Some(resolved_at));
    assert_eq!(stored.updated_at, resolved_at);
    assert_eq!(
        stored
            .requesters
            .iter()
            .map(|requester| (requester.user_id.clone(), requester.requested_at))
            .collect::<Vec<_>>(),
        vec![
            ("user-a".to_string(), created_at),
            ("user-b".to_string(), joined_at),
        ]
    );
    let by_title = store
        .requester_user_ids_by_title_ids(&["title-imported".to_string()])
        .await
        .expect("requester lookup");
    assert_eq!(
        by_title.get("title-imported"),
        Some(&vec!["user-a".to_string(), "user-b".to_string()]),
        "the imported title reads as requested by both: {by_title:?}"
    );
    assert_eq!(
        domain_event_count(&services).await,
        events_before,
        "an import records no event, so nothing notifies"
    );
    let claims: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lifecycle_claims")
        .fetch_one(services.pool())
        .await
        .expect("count claims");
    assert_eq!(claims, 0, "an import makes no lease claim");

    let mut again = imported;
    again.request.id = "request-again".to_string();
    assert!(
        !store
            .import_completed_request(again)
            .await
            .expect("re-import"),
        "a title that already has a request is skipped"
    );
    assert!(store.get("request-again").await.expect("read").is_none());

    let _ = std::fs::remove_file(db);
}

async fn domain_event_count(services: &SqliteServices) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM domain_events")
        .fetch_one(services.pool())
        .await
        .expect("count domain events")
}
