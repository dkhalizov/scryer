//! Two grabs of one torrent share one client job: which grab, import and
//! cleanup each download gets. On Postgres over the real schema (D151);
//! skipped unless `SCRYER_TEST_POSTGRES_URL` names an isolated test database.

use scryer_application::{DownloadSubmissionRepository, ImportRepository};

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
