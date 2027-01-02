use std::str::FromStr;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use super::{LineageError, PullRequestLineage, VerifiedLineage, pull_request_lineage, record_base};

const RUNS: &str = include_str!("../../../../migrations/0100-api-runs.sql");
const BLOBS: &str = include_str!("../../../../migrations/0130-api-blobs.sql");
const CHANGES: &str = include_str!("../../../../migrations/0255-api-run-changes.sql");
const LINEAGE: &str = include_str!("../../../../migrations/0485-fb09-run-lineage.sql");
const ORG: &str = "org";
const PROJECT: &str = "project";

struct Fixture {
    admin: PgPool,
    pool: PgPool,
    database: String,
}

impl Fixture {
    async fn new() -> Self {
        let url = std::env::var("SCARLETT_PG_TEST_URL")
            .expect("SCARLETT_PG_TEST_URL must name the disposable PostgreSQL database");
        let options = PgConnectOptions::from_str(&url).expect("valid PostgreSQL URL");
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .expect("connect PostgreSQL");
        let database = format!("fb09_lineage_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(&admin)
            .await
            .expect("create database");
        let options = options.database(&database);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .expect("connect database");
        crate::flow::store::schema::install(&pool)
            .await
            .expect("install flow schema");
        for migration in [RUNS, BLOBS, CHANGES, LINEAGE] {
            sqlx::raw_sql(migration)
                .execute(&pool)
                .await
                .expect("install migration");
        }
        Self {
            admin,
            pool,
            database,
        }
    }

    async fn add_run(&self, run_id: Uuid) {
        sqlx::query(
            "INSERT INTO flow.graph (digest, source, body) VALUES ($1, '', $1) ON CONFLICT DO NOTHING",
        )
        .bind([0_u8; 32].as_slice())
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO flow.shard (shard, slot, engine_version) VALUES (0, 0, 1) ON CONFLICT DO NOTHING",
        )
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
             VALUES ($1, 0, $2, $3, $4, 1)",
        )
        .bind(run_id)
        .bind(PROJECT)
        .bind(run_id.to_string())
        .bind([0_u8; 32].as_slice())
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs
             (org,project_id,run_id,request_digest,title) VALUES ($1,$2,$3,$4,'run')",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(run_id)
        .bind([0_u8; 32].as_slice())
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.scarlett_api_run_changes (org,project_id,run_id)
             VALUES ($1,$2,$3)",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(run_id)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn record_verified_base(&self, run_id: Uuid, commit: &str) {
        let mut transaction = self.pool.begin().await.unwrap();
        record_base(&mut transaction, ORG, PROJECT, run_id, &base(commit))
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }

    async fn capture_final(&self, run_id: Uuid, hash: &str, diff: &[u8]) {
        sqlx::query("INSERT INTO public.scarlett_api_blobs (hash,content,size) VALUES ($1,$2,$3)")
            .bind(hash)
            .bind(diff)
            .bind(diff.len() as i64)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO public.scarlett_api_blob_owners (org,project_id,run_id,hash)
             VALUES ($1,$2,$3,$4)",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(run_id)
        .bind(hash)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE public.scarlett_api_run_changes SET
             final_sha=$4, final_diff_hash=$5, final_state='captured',
             concluded_at=to_timestamp(1700000000), final_truncated=false
             WHERE org=$1 AND project_id=$2 AND run_id=$3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(run_id)
        .bind("f".repeat(40))
        .bind(hash)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn close(self) {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.database))
            .execute(&self.admin)
            .await
            .expect("drop database");
        self.admin.close().await;
    }
}

fn base(commit: &str) -> VerifiedLineage {
    VerifiedLineage {
        repository: "https://github.com/owner/repo".to_owned(),
        base_branch: "main".to_owned(),
        base_commit: commit.to_owned(),
        run_branch: "train/run".to_owned(),
    }
}

#[derive(sqlx::FromRow)]
struct LineageRow {
    repository: String,
    base_commit: String,
}

async fn row(pool: &PgPool, run_id: Uuid) -> LineageRow {
    sqlx::query_as::<_, LineageRow>(
        "SELECT repository,base_commit FROM public.scarlett_api_run_lineage
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(run_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn identical_base_retry_is_idempotent() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    fixture
        .record_verified_base(run_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await;
    fixture
        .record_verified_base(run_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await;
    let stored = row(&fixture.pool, run_id).await;
    assert_eq!(
        stored.base_commit,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    assert_eq!(stored.repository, "https://github.com/owner/repo");
    fixture.close().await;
}

#[tokio::test]
async fn conflicting_base_is_rejected_without_changes() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    fixture
        .record_verified_base(run_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await;

    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_base(
        &mut transaction,
        ORG,
        PROJECT,
        run_id,
        &base("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, LineageError::ConflictingBase { run_id: id } if id == run_id));
    transaction.rollback().await.unwrap();

    let stored = row(&fixture.pool, run_id).await;
    assert_eq!(
        stored.base_commit,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    fixture.close().await;
}

#[tokio::test]
async fn concurrent_conflicting_bases_have_exactly_one_winner() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;

    let attempt = |commit: &'static str| {
        let pool = fixture.pool.clone();
        async move {
            let mut transaction = pool.begin().await.unwrap();
            let result = record_base(&mut transaction, ORG, PROJECT, run_id, &base(commit)).await;
            match result {
                Ok(()) => {
                    transaction.commit().await.unwrap();
                    true
                }
                Err(LineageError::ConflictingBase { .. }) => {
                    transaction.rollback().await.unwrap();
                    false
                }
                Err(error) => panic!("unexpected error: {error}"),
            }
        }
    };
    let (first_won, second_won) = tokio::join!(
        attempt("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        attempt("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
    assert_ne!(first_won, second_won);

    let stored = row(&fixture.pool, run_id).await;
    let expected = if first_won {
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    } else {
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
    };
    assert_eq!(stored.base_commit, expected);
    fixture.close().await;
}

#[tokio::test]
async fn base_for_missing_run_is_rejected() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_base(
        &mut transaction,
        ORG,
        PROJECT,
        run_id,
        &base("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, LineageError::RunNotFound { run_id: id, .. } if id == run_id));
    transaction.rollback().await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn foreign_scoped_base_is_rejected() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_base(
        &mut transaction,
        "other-org",
        PROJECT,
        run_id,
        &base("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, LineageError::RunNotFound { .. }));
    transaction.rollback().await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn projection_requires_verified_base_and_captured_final() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;

    let absent = pull_request_lineage(&fixture.pool, ORG, PROJECT, run_id)
        .await
        .unwrap();
    assert!(absent.is_none());

    fixture
        .record_verified_base(run_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await;
    let pending = pull_request_lineage(&fixture.pool, ORG, PROJECT, run_id)
        .await
        .unwrap();
    assert!(pending.is_none());
    fixture.close().await;
}

#[tokio::test]
async fn projection_reads_scoped_metadata_and_owned_diff() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    fixture
        .record_verified_base(run_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await;
    let hash = "a".repeat(64);
    let diff = b"diff --git a/f b/f\n".to_vec();
    fixture.capture_final(run_id, &hash, &diff).await;

    let projected = pull_request_lineage(&fixture.pool, ORG, PROJECT, run_id)
        .await
        .unwrap()
        .expect("captured lineage projects");
    let PullRequestLineage {
        lineage,
        final_sha,
        diff: projected_diff,
        final_state,
        final_truncated,
        concluded_at,
    } = projected;
    assert_eq!(lineage, base("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert_eq!(final_sha, "f".repeat(40));
    assert_eq!(projected_diff, diff);
    assert_eq!(final_state, "captured");
    assert!(!final_truncated);
    assert_eq!(concluded_at.timestamp(), 1_700_000_000);

    let foreign = pull_request_lineage(&fixture.pool, "other-org", PROJECT, run_id)
        .await
        .unwrap();
    assert!(foreign.is_none());
    fixture.close().await;
}

#[tokio::test]
async fn projection_ignores_final_without_owned_diff_blob() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    fixture
        .record_verified_base(run_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await;
    let hash = "c".repeat(64);
    sqlx::query("INSERT INTO public.scarlett_api_blobs (hash,content,size) VALUES ($1,$2,0)")
        .bind(&hash)
        .bind(&[][..])
        .execute(&fixture.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE public.scarlett_api_run_changes SET
         final_sha=$4, final_diff_hash=$5, final_state='captured',
         concluded_at=to_timestamp(1700000000)
         WHERE org=$1 AND project_id=$2 AND run_id=$3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(run_id)
    .bind("f".repeat(40))
    .bind(&hash)
    .execute(&fixture.pool)
    .await
    .unwrap();

    let projected = pull_request_lineage(&fixture.pool, ORG, PROJECT, run_id)
        .await
        .unwrap();
    assert!(projected.is_none());
    fixture.close().await;
}
