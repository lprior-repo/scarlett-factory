use std::str::FromStr;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use super::{LineageError, PullRequestLineage, VerifiedLineage, pull_request_lineage, record_base};

const LINEAGE_MIGRATION: &str = include_str!("../../../../migrations/0485-fb09-run-lineage.sql");
const ORG: &str = "org";
const PROJECT: &str = "project";

const PREREQUISITE: &str = r#"
CREATE TABLE public.scarlett_api_runs (
    org text NOT NULL, project_id text NOT NULL, run_id uuid NOT NULL,
    PRIMARY KEY (org, project_id, run_id));
CREATE TABLE public.scarlett_api_blobs (
    hash text PRIMARY KEY, content bytea NOT NULL, size bigint NOT NULL);
CREATE TABLE public.scarlett_api_blob_owners (
    org text NOT NULL, project_id text NOT NULL, run_id uuid NOT NULL,
    hash text NOT NULL REFERENCES public.scarlett_api_blobs (hash),
    PRIMARY KEY (run_id, hash));
CREATE INDEX scarlett_api_blob_owners_scope
    ON public.scarlett_api_blob_owners (org, project_id, run_id, hash);
CREATE TABLE public.scarlett_api_run_changes (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    base_commit text,
    base_state text NOT NULL DEFAULT 'pending'
        CHECK (base_state IN ('pending', 'captured', 'unavailable')),
    base_detail text,
    final_sha text,
    final_diff_hash text,
    final_state text NOT NULL DEFAULT 'pending'
        CHECK (final_state IN ('pending', 'captured', 'unavailable')),
    final_detail text,
    concluded_at timestamptz,
    final_truncated boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id),
    CONSTRAINT scarlett_api_run_changes_run_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CHECK (base_commit IS NULL OR octet_length(base_commit) BETWEEN 4 AND 128),
    CHECK (final_sha IS NULL OR octet_length(final_sha) BETWEEN 4 AND 128),
    CHECK (final_diff_hash IS NULL OR final_diff_hash ~ '^[0-9a-f]{64}$'),
    CHECK (base_state <> 'captured' OR base_commit IS NOT NULL),
    CHECK (base_state <> 'unavailable' OR base_detail IS NOT NULL),
    CHECK (final_state <> 'captured'
        OR (final_sha IS NOT NULL AND final_diff_hash IS NOT NULL AND concluded_at IS NOT NULL)),
    CHECK (final_state <> 'unavailable' OR final_detail IS NOT NULL),
    CHECK (final_diff_hash IS NULL OR final_state = 'captured')
);
CREATE INDEX scarlett_api_run_changes_run
    ON public.scarlett_api_run_changes (run_id);
"#;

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
        sqlx::raw_sql(PREREQUISITE)
            .execute(&pool)
            .await
            .expect("install 0255 prerequisite tables");
        sqlx::raw_sql(LINEAGE_MIGRATION)
            .execute(&pool)
            .await
            .expect("install lineage migration");
        Self {
            admin,
            pool,
            database,
        }
    }

    async fn add_run(&self, run_id: Uuid) {
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs (org,project_id,run_id) VALUES ($1,$2,$3)",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(run_id)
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
    fixture.record_verified_base(run_id, "1111111111111111111111111111111111111111").await;
    fixture.record_verified_base(run_id, "1111111111111111111111111111111111111111").await;
    let stored = row(&fixture.pool, run_id).await;
    assert_eq!(stored.base_commit, "1111111111111111111111111111111111111111");
    assert_eq!(stored.repository, "https://github.com/owner/repo");
    fixture.close().await;
}

#[tokio::test]
async fn conflicting_base_is_rejected_without_changes() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    fixture.record_verified_base(run_id, "1111111111111111111111111111111111111111").await;

    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_base(&mut transaction, ORG, PROJECT, run_id, &base("2222222222222222222222222222222222222222"))
        .await
        .unwrap_err();
    assert!(matches!(error, LineageError::ConflictingBase { run_id: id } if id == run_id));
    transaction.rollback().await.unwrap();

    let stored = row(&fixture.pool, run_id).await;
    assert_eq!(stored.base_commit, "1111111111111111111111111111111111111111");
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
    let (first_won, second_won) = tokio::join!(attempt("1111111111111111111111111111111111111111"), attempt("2222222222222222222222222222222222222222"));
    assert_ne!(first_won, second_won);

    let stored = row(&fixture.pool, run_id).await;
    let expected = if first_won { "1111111111111111111111111111111111111111" } else { "2222222222222222222222222222222222222222" };
    assert_eq!(stored.base_commit, expected);
    fixture.close().await;
}

#[tokio::test]
async fn base_for_missing_run_is_rejected() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_base(&mut transaction, ORG, PROJECT, run_id, &base("1111111111111111111111111111111111111111"))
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
    let error = record_base(&mut transaction, "other-org", PROJECT, run_id, &base("1111111111111111111111111111111111111111"))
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

    fixture.record_verified_base(run_id, "1111111111111111111111111111111111111111").await;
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
    fixture.record_verified_base(run_id, "1111111111111111111111111111111111111111").await;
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
    assert_eq!(lineage, base("1111111111111111111111111111111111111111"));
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
    fixture.record_verified_base(run_id, "1111111111111111111111111111111111111111").await;
    let hash = "c".repeat(64);
    sqlx::query("INSERT INTO public.scarlett_api_blobs (hash,content,size) VALUES ($1,$2,0)")
        .bind(&hash)
        .bind(&[] as &[u8])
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
