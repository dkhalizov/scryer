//! Two grabs of one torrent share one client job: which grab, import and
//! cleanup each download gets. On Postgres over the real schema (D151);
//! skipped unless `SCRYER_TEST_POSTGRES_URL` names an isolated test database.

use scryer_application::{DownloadCleanupClaim, DownloadSubmissionRepository, ImportRepository};

use super::super::download_submission_store::DownloadSubmissionStore;
use super::super::import_store::ImportStore;
use super::*;

const JOB: &str = "0123456789abcdef0123456789abcdef01234567";

struct Fixture {
    pool: sqlx::PgPool,
    schema: String,
    store: ImportStore,
    submissions: DownloadSubmissionStore,
    first: DownloadId,
    second: DownloadId,
}

impl Fixture {
    /// One client job grabbed as `first`, then as `second`.
    async fn new() -> Option<Self> {
        let Ok(url) = std::env::var("SCRYER_TEST_POSTGRES_URL") else {
            eprintln!("skipped: SCRYER_TEST_POSTGRES_URL must name an isolated test database");
            return None;
        };
        let schema = format!("shared_job_{}", Id::new().0.replace('-', ""));
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        for sql in [
            format!("CREATE SCHEMA {schema}; SET search_path TO {schema}"),
            include_str!("../../../../scryer/src/db/postgres/baselines/0341_baseline.sql")
                .to_string(),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await
                .unwrap();
        }
        let datastore = StoreDatastore::Postgres { pool: pool.clone() };
        let fixture = Self {
            store: ImportStore::new(datastore.clone()),
            submissions: DownloadSubmissionStore::new(datastore),
            pool,
            schema,
            first: DownloadId::new(),
            second: DownloadId::new(),
        };
        for id in [fixture.first, fixture.second] {
            fixture.add_download(&id.to_string()).await;
        }
        Some(fixture)
    }

    async fn run(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    async fn add_download(&self, id: &str) {
        self.run(&format!(
            "INSERT INTO downloads (id, origin, created_at)
             VALUES ('{id}', 'scryer_submission', '2026-01-01T00:00:00Z')"
        ))
        .await;
    }

    async fn track_first_as(&self, state: &str, reason: &str) {
        let first = self.first;
        self.run(&format!(
            "INSERT INTO download_identity_states
                 (id, identity_key, canonical_download_id, tracked_state, reason,
                  created_at, updated_at)
             VALUES ('state', 'state', '{first}', '{state}', '{reason}',
                 '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z')"
        ))
        .await;
    }

    async fn close(self) {
        self.run(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .await;
        self.pool.close().await;
    }

    async fn queue(&self, title: &str, download: Option<DownloadId>) -> AppResult<String> {
        self.store
            .queue_import_request_with_identity_for_download(
                job(),
                ImportType::MovieDownload.as_str().to_string(),
                format!(r#"{{"title_id":"{title}"}}"#),
                Some(DownloadSubmissionIdentity {
                    download_id: Some(JOB.to_string()),
                }),
                download.as_ref(),
            )
            .await
    }

    async fn record(&self, id: &str) -> ImportRecord {
        self.store.get_import_by_id(id).await.unwrap().unwrap()
    }

    async fn canonical(&self, id: &str) -> Option<DownloadId> {
        self.store
            .canonical_download_id_for_import(id)
            .await
            .unwrap()
    }

    /// The import as a restart leaves one that ran: no worker, and nothing
    /// written since.
    async fn left_running(&self, import: &str, status: ImportStatus) {
        self.store
            .update_import_status(import, status, None)
            .await
            .unwrap();
        self.run(&format!(
            "UPDATE imports SET updated_at = '2026-01-01T00:00:00Z' WHERE id = '{import}'"
        ))
        .await;
    }

    async fn assert_second_is_refused(&self, case: &str) {
        let error = self
            .queue("title-b", Some(self.second))
            .await
            .expect_err(case);
        assert_eq!(
            error.reason(),
            Some(scryer_application::error_reasons::import::DOWNLOAD_ALREADY_BEING_IMPORTED),
            "{case}: {error:?}"
        );
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM imports")
            .fetch_one(&self.pool)
            .await
            .unwrap();
        assert_eq!(rows, 1, "{case}");
    }
}

fn job() -> ClientJobLocator {
    ClientJobLocator::new(Some("client-1"), "qbittorrent", JOB)
}

/// The newest grab answers a read of one, in whatever order the rows were
/// written, and grabs of the same instant are ordered by id.
#[tokio::test]
async fn postgres_a_client_job_grabbed_twice_reads_newest_grab_first() {
    let rows = [
        ("00000000-0000-4000-8000-0000000000a1", "title-first", 2),
        ("00000000-0000-4000-8000-0000000000a2", "title-second", 3),
        ("00000000-0000-4000-8000-0000000000a3", "title-third", 3),
    ];
    for order in [[0, 1, 2], [2, 1, 0]] {
        let Some(fixture) = Fixture::new().await else {
            return;
        };
        for (id, title, day) in order.map(|index| rows[index]) {
            fixture.add_download(id).await;
            fixture
                .run(&format!(
                    "INSERT INTO download_submissions
                         (id, title_id, facet, download_client_id, download_client_type,
                          download_client_item_id, download_id, submitted_at)
                     VALUES ('{id}', '{title}', 'movie', 'client-1', 'qbittorrent',
                         '{JOB}', '{JOB}', '2026-01-0{day}T03:04:05Z')"
                ))
                .await;
        }

        let listed = fixture
            .submissions
            .list_by_client_item_id(&job())
            .await
            .expect("grabs should list");
        assert_eq!(
            listed
                .iter()
                .map(|submission| submission.title_id.as_str())
                .collect::<Vec<_>>(),
            ["title-third", "title-second", "title-first"]
        );
        let newest = fixture
            .submissions
            .find_by_client_item_id(&job())
            .await
            .expect("grab should load")
            .expect("grab should exist");
        assert_eq!(newest.title_id, "title-third");
        fixture.close().await;
    }
}

/// The batch read names the download of each import that has one, over more
/// ids than one statement takes, and leaves the others out.
#[tokio::test]
async fn postgres_canonical_download_ids_are_read_for_a_batch_of_imports() {
    let Some(fixture) = Fixture::new().await else {
        return;
    };
    let mut ids = Vec::new();
    for (item, download) in [
        ("batch-first", Some(fixture.first)),
        ("batch-none", None),
        ("batch-second", Some(fixture.second)),
    ] {
        ids.push(
            fixture
                .store
                .queue_import_request_with_identity_for_download(
                    ClientJobLocator::new(Some("client-1"), "qbittorrent", item),
                    ImportType::MovieDownload.as_str().to_string(),
                    "{}".to_string(),
                    None,
                    download.as_ref(),
                )
                .await
                .expect("queue import"),
        );
    }
    // The last import is asked for in a later statement than the first.
    let mut asked = ids[..2].to_vec();
    asked.extend((0..1000).map(|index| format!("missing-{index}")));
    asked.push(ids[2].clone());

    assert_eq!(
        fixture
            .store
            .canonical_download_ids_for_imports(&asked)
            .await
            .expect("batch read"),
        std::collections::HashMap::from([
            (ids[0].clone(), fixture.first),
            (ids[2].clone(), fixture.second),
        ])
    );
    fixture.close().await;
}

/// A download is over when it was ignored, or when its removal or a later
/// grab of the job ended it. Its waiting import then makes room, with its
/// payload and any result it has kept.
#[tokio::test]
async fn postgres_a_second_grab_gets_its_own_import_once_the_first_download_is_over() {
    for case in ["ignored", "ended", "ended binding"] {
        let Some(fixture) = Fixture::new().await else {
            return;
        };
        let (first, second) = (fixture.first, fixture.second);
        let first_import = fixture.queue("title-a", Some(first)).await.unwrap();
        let end = match case {
            "ignored" => {
                fixture.track_first_as("ignored", "").await;
                String::new()
            }
            "ended" => {
                format!("UPDATE downloads SET terminal_at = now() WHERE id = '{first}'")
            }
            _ => format!(
                "INSERT INTO download_client_bindings
                     (download_id, client_type_snapshot, native_item_id, created_at, ended_at)
                 VALUES ('{first}', 'qbittorrent', '{JOB}', now(), now());
                 UPDATE imports SET result_json = '{{\"kept\":true}}'"
            ),
        };
        fixture.run(&end).await;

        let second_import = fixture.queue("title-b", Some(second)).await.expect(case);

        assert_ne!(second_import, first_import, "{case}");
        let queued = fixture.record(&second_import).await;
        assert_eq!(queued.status, ImportStatus::Pending, "{case}");
        assert!(queued.payload_json.contains("title-b"), "{case}");
        assert_eq!(fixture.canonical(&second_import).await, Some(second));

        let settled = fixture.record(&first_import).await;
        assert_eq!(settled.status, ImportStatus::Failed, "{case}");
        assert!(settled.finished_at.is_some(), "{case}");
        assert!(settled.payload_json.contains("title-a"), "{case}");
        assert_eq!(fixture.canonical(&first_import).await, Some(first));
        assert_eq!(
            settled.result_json.expect(case).contains("kept"),
            case == "ended binding"
        );

        // The second download queued again keeps its record.
        assert_eq!(
            fixture.queue("title-b", Some(second)).await.unwrap(),
            second_import,
            "{case}"
        );
        fixture.close().await;
    }
}

#[tokio::test]
async fn postgres_a_second_grab_is_refused_while_the_first_download_is_not_over() {
    for state in [None, Some("import_pending"), Some("import_blocked")] {
        let Some(fixture) = Fixture::new().await else {
            return;
        };
        let first_import = fixture.queue("title-a", Some(fixture.first)).await.unwrap();
        if let Some(state) = state {
            fixture.track_first_as(state, "").await;
        }

        fixture
            .assert_second_is_refused(state.unwrap_or("untracked"))
            .await;

        let kept = fixture.record(&first_import).await;
        assert_eq!(kept.status, ImportStatus::Pending, "{state:?}");
        assert_eq!(kept.result_json, None, "{state:?}");
        fixture.close().await;
    }
}

/// An import that runs is never settled under its worker, even when its
/// download is over. Once it finishes the second grab is queued.
#[tokio::test]
async fn postgres_a_second_grab_waits_for_the_first_downloads_running_import() {
    for status in [ImportStatus::Running, ImportStatus::Processing] {
        let Some(fixture) = Fixture::new().await else {
            return;
        };
        let first_import = fixture.queue("title-a", Some(fixture.first)).await.unwrap();
        fixture.track_first_as("ignored", "").await;
        fixture
            .store
            .update_import_status(&first_import, status, None)
            .await
            .unwrap();

        fixture.assert_second_is_refused(status.as_str()).await;
        assert_eq!(fixture.record(&first_import).await.status, status);

        fixture
            .store
            .update_import_status(&first_import, ImportStatus::Completed, None)
            .await
            .unwrap();
        let second_import = fixture
            .queue("title-b", Some(fixture.second))
            .await
            .expect("the first import finished");
        assert_ne!(second_import, first_import);
        assert_eq!(
            fixture.record(&first_import).await.status,
            ImportStatus::Completed
        );
        fixture.close().await;
    }
}

/// An import a restart cut off has no worker left to end it. Once it is past
/// the age a running import may stay silent and its download is over, a grab of
/// the same client job settles it.
#[tokio::test]
async fn postgres_a_second_grab_replaces_an_import_left_running_by_a_restart() {
    for status in [ImportStatus::Running, ImportStatus::Processing] {
        let Some(fixture) = Fixture::new().await else {
            return;
        };
        let first_import = fixture.queue("title-a", Some(fixture.first)).await.unwrap();
        fixture.left_running(&first_import, status).await;

        // Its download may still finish it.
        fixture.assert_second_is_refused("not over").await;
        assert_eq!(fixture.record(&first_import).await.status, status);

        fixture.track_first_as("ignored", "").await;
        let second_import = fixture
            .queue("title-b", Some(fixture.second))
            .await
            .expect(status.as_str());
        assert_ne!(second_import, first_import);
        assert_eq!(
            fixture.canonical(&second_import).await,
            Some(fixture.second)
        );
        assert_eq!(
            fixture.record(&first_import).await.status,
            ImportStatus::Failed
        );
        fixture.close().await;
    }
}

/// An import retry that is still being recovered owns its import, however old.
#[tokio::test]
async fn postgres_a_second_grab_waits_for_an_import_whose_retry_is_being_recovered() {
    let Some(fixture) = Fixture::new().await else {
        return;
    };
    let first_import = fixture.queue("title-a", Some(fixture.first)).await.unwrap();
    fixture
        .left_running(&first_import, ImportStatus::Processing)
        .await;
    fixture
        .track_first_as(
            "ignored",
            scryer_application::IMPORT_RETRY_TRACKED_STATE_REASON,
        )
        .await;

    fixture.assert_second_is_refused("retry recovery").await;
    assert_eq!(
        fixture.record(&first_import).await.status,
        ImportStatus::Processing
    );
    fixture.close().await;
}

/// The same download queued again, one queued without an id, and one whose
/// import has no id yet all land on the active import, cut off or not.
#[tokio::test]
async fn postgres_an_import_is_reused_unless_it_belongs_to_another_download() {
    let Some(fixture) = Fixture::new().await else {
        return;
    };
    let import = fixture.queue("title-a", None).await.unwrap();
    assert_eq!(fixture.canonical(&import).await, None);
    for download in [Some(fixture.first), Some(fixture.first), None] {
        assert_eq!(fixture.queue("title-a", download).await.unwrap(), import);
        assert_eq!(fixture.canonical(&import).await, Some(fixture.first));
    }

    fixture
        .left_running(&import, ImportStatus::Processing)
        .await;
    fixture.track_first_as("ignored", "").await;
    assert_eq!(
        fixture.queue("title-a", Some(fixture.first)).await.unwrap(),
        import
    );
    assert_eq!(
        fixture.record(&import).await.status,
        ImportStatus::Processing
    );
    fixture.close().await;
}

/// Both downloads read the torrent's files: a delivery that still reads them
/// for the first, or a manual import of it, defers the second's cleanup.
/// Another client job is not held.
#[tokio::test]
async fn postgres_a_cleanup_claim_waits_for_every_import_of_the_client_job() {
    let Some(fixture) = Fixture::new().await else {
        return;
    };
    let import = fixture.queue("title-a", Some(fixture.first)).await.unwrap();
    fixture
        .store
        .update_import_status(&import, ImportStatus::Completed, None)
        .await
        .unwrap();
    let unrelated = DownloadId::new();
    fixture.add_download(&unrelated.to_string()).await;
    for (download, item) in [(fixture.second, JOB), (unrelated, "another-job")] {
        fixture
            .run(&format!(
                "INSERT INTO download_cleanup
                     (download_id, client_id, client_type, item_id, tracked_state,
                      next_attempt_at, created_at, updated_at)
                 VALUES ('{download}', 'client-1', 'qbittorrent', '{item}', 'imported',
                     '2026-01-03T00:00:00Z', '2026-01-03T00:00:00Z', '2026-01-03T00:00:00Z')"
            ))
            .await;
    }
    let claim = async |download: DownloadId| {
        fixture
            .submissions
            .claim_download_cleanup(&download)
            .await
            .unwrap()
    };

    fixture
        .store
        .set_archive_processing_pending(&import, true)
        .await
        .unwrap();
    assert!(matches!(
        claim(fixture.second).await,
        DownloadCleanupClaim::Deferred
    ));
    assert!(matches!(
        claim(unrelated).await,
        DownloadCleanupClaim::Claimed(_)
    ));

    fixture
        .store
        .set_archive_processing_pending(&import, false)
        .await
        .unwrap();
    fixture
        .run("UPDATE imports SET import_type = 'manual_import', status = 'pending'")
        .await;
    assert!(matches!(
        claim(fixture.second).await,
        DownloadCleanupClaim::Deferred
    ));

    fixture.run("UPDATE imports SET status = 'completed'").await;
    assert!(matches!(
        claim(fixture.second).await,
        DownloadCleanupClaim::Claimed(_)
    ));
    fixture.close().await;
}

/// An import-blocked submission is listed with the folder its latest import
/// request to name one recorded, and goes missing only when it is released.
#[tokio::test]
async fn postgres_an_import_blocked_download_is_listed_and_released() {
    let Some(f) = Fixture::new().await else {
        return;
    };
    let first = f.first;
    f.track_first_as("import_blocked", "after_import").await;
    for (id, item, state) in [
        (f.first, JOB, "import_blocked"),
        (f.second, "other-job", "downloading"),
    ] {
        f.run(&format!(
            "INSERT INTO download_submissions
                 (id, title_id, facet, download_client_id, download_client_type,
                  download_client_item_id, tracked_state)
             VALUES ('{id}', 'title-a', 'movie', 'client-1', 'qbittorrent', '{item}', '{state}')"
        ))
        .await;
    }
    for (import, day, payload) in [
        ("old", 1, r#"{"completed":{"dest_dir":"/downloads/Old"}}"#),
        ("new", 2, r#"{"completed":{"dest_dir":"/downloads/New"}}"#),
        ("manual", 3, r#"{"title_id":"title-a"}"#),
    ] {
        f.run(&format!(
            "INSERT INTO imports
                 (id, source_system, source_ref, import_type, payload_json,
                  canonical_download_id, created_at, updated_at)
             VALUES ('{import}', 'qbittorrent', '{import}', 'movie_download', '{payload}',
                 '{first}', '2026-01-0{day}T00:00:00Z', '2026-01-0{day}T00:00:00Z')"
        ))
        .await;
    }

    let blocked = f
        .submissions
        .list_import_blocked_submissions()
        .await
        .unwrap();
    assert_eq!(
        blocked,
        vec![scryer_application::ImportBlockedSubmission {
            download_id: first,
            source: job(),
            output_dir: Some("/downloads/New".to_string()),
        }]
    );

    let mut transition = scryer_application::ClientPresenceTransition {
        download_id: first,
        source: job(),
        identity: DownloadSubmissionIdentity::default(),
        expected_state: Some("import_blocked".into()),
        state: scryer_domain::TrackedDownloadState::Missing,
        reason: Some("DOWNLOAD_CLIENT_ITEM_MISSING".into()),
        detail: Some("durable-event-intent".into()),
        scopes: Vec::new(),
        release_import_blocked: false,
    };
    let release = async |transition: &scryer_application::ClientPresenceTransition| {
        f.submissions
            .transition_client_presence(transition)
            .await
            .unwrap()
    };
    assert!(!release(&transition).await, "an import outcome is kept");
    transition.release_import_blocked = true;
    assert!(release(&transition).await);
    assert!(
        f.submissions
            .list_import_blocked_submissions()
            .await
            .unwrap()
            .is_empty()
    );
    f.close().await;
}
