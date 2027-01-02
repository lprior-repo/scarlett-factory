use std::str::FromStr;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use super::{FinalLineage, LineageError, VerifiedLineage, record_base, record_final};

const LINEAGE_MIGRATION: &str = include_str!("../../../../migrations/0485-fb09-run-lineage.sql");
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
        sqlx::raw_sql(
            "CREATE TABLE public.scarlett_api_runs (
                 org text NOT NULL, project_id text NOT NULL, run_id uuid NOT NULL,
                 PRIMARY KEY (org, project_id, run_id));
             CREATE TABLE public.scarlett_api_blobs (
                 hash text PRIMARY KEY, content bytea NOT NULL, size bigint NOT NULL);
             CREATE TABLE public.scarlett_api_blob_owners (
                 org text NOT NULL, project_id text NOT NULL, run_id uuid NOT NULL,
                 hash text NOT NULL, PRIMARY KEY (run_id, hash));",
        )
        .execute(&pool)
        .await
        .expect("install fixture tables");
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
    }

    async fn own_blob(&self, run_id: Uuid, hash: &str) {
        sqlx::query("INSERT INTO public.scarlett_api_blobs (hash,content,size) VALUES ($1,$2,0)")
            .bind(hash)
            .bind(&[][..])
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
        repository: "owner/repo".to_owned(),
        base_branch: "main".to_owned(),
        base_commit: commit.to_owned(),
        run_branch: "train/run".to_owned(),
    }
}

fn final_metadata(hash: &str) -> FinalLineage {
    FinalLineage {
        final_sha: "f".repeat(40),
        final_diff_hash: hash.to_owned(),
        final_state: "succeeded".to_owned(),
        final_truncated: false,
        concluded_at: jiff::Timestamp::from_millisecond(1_700_000_000_000).unwrap(),
    }
}

#[derive(sqlx::FromRow)]
struct LineageRow {
    repository: String,
    base_commit: String,
    final_sha: Option<String>,
    final_diff_hash: Option<String>,
    final_state: Option<String>,
}

async fn row(pool: &PgPool, run_id: Uuid) -> LineageRow {
    sqlx::query_as::<_, LineageRow>(
        "SELECT repository,base_commit,final_sha,final_diff_hash,final_state
         FROM public.scarlett_api_run_lineage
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
async fn identical_base_retry_after_finalization_preserves_final_metadata() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    let hash = "a".repeat(64);
    fixture.own_blob(run_id, &hash).await;

    let mut transaction = fixture.pool.begin().await.unwrap();
    record_base(&mut transaction, ORG, PROJECT, run_id, &base("b1"))
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let mut transaction = fixture.pool.begin().await.unwrap();
    record_final(
        &mut transaction,
        ORG,
        PROJECT,
        run_id,
        &final_metadata(&hash),
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();

    let mut transaction = fixture.pool.begin().await.unwrap();
    record_base(&mut transaction, ORG, PROJECT, run_id, &base("b1"))
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let stored = row(&fixture.pool, run_id).await;
    assert_eq!(stored.base_commit, "b1");
    assert_eq!(stored.final_sha.as_deref(), Some("f".repeat(40).as_str()));
    assert_eq!(stored.final_diff_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(stored.final_state.as_deref(), Some("succeeded"));
    fixture.close().await;
}

#[tokio::test]
async fn conflicting_base_after_finalization_is_rejected_without_changes() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;
    let hash = "b".repeat(64);
    fixture.own_blob(run_id, &hash).await;

    let mut transaction = fixture.pool.begin().await.unwrap();
    record_base(&mut transaction, ORG, PROJECT, run_id, &base("b1"))
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let mut transaction = fixture.pool.begin().await.unwrap();
    record_final(
        &mut transaction,
        ORG,
        PROJECT,
        run_id,
        &final_metadata(&hash),
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();

    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_base(&mut transaction, ORG, PROJECT, run_id, &base("b2"))
        .await
        .unwrap_err();
    assert!(matches!(error, LineageError::ConflictingBase { run_id: id } if id == run_id));
    transaction.rollback().await.unwrap();

    let stored = row(&fixture.pool, run_id).await;
    assert_eq!(stored.base_commit, "b1");
    assert_eq!(stored.final_diff_hash.as_deref(), Some(hash.as_str()));
    fixture.close().await;
}

#[tokio::test]
async fn concurrent_conflicting_bases_have_exactly_one_winner() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;

    let first = {
        let pool = fixture.pool.clone();
        async move {
            let mut transaction = pool.begin().await.unwrap();
            let result = record_base(&mut transaction, ORG, PROJECT, run_id, &base("b1")).await;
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
    let second = {
        let pool = fixture.pool.clone();
        async move {
            let mut transaction = pool.begin().await.unwrap();
            let result = record_base(&mut transaction, ORG, PROJECT, run_id, &base("b2")).await;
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
    let (first_won, second_won) = tokio::join!(first, second);
    assert_ne!(first_won, second_won);

    let stored = row(&fixture.pool, run_id).await;
    let expected = if first_won { "b1" } else { "b2" };
    assert_eq!(stored.base_commit, expected);
    assert_eq!(stored.repository, "owner/repo");
    assert!(stored.final_sha.is_none());
    fixture.close().await;
}

#[tokio::test]
async fn final_without_owned_diff_blob_is_rejected() {
    let fixture = Fixture::new().await;
    let run_id = Uuid::new_v4();
    fixture.add_run(run_id).await;

    let mut transaction = fixture.pool.begin().await.unwrap();
    record_base(&mut transaction, ORG, PROJECT, run_id, &base("b1"))
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let mut transaction = fixture.pool.begin().await.unwrap();
    let error = record_final(
        &mut transaction,
        ORG,
        PROJECT,
        run_id,
        &final_metadata(&"c".repeat(64)),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, LineageError::DiffNotOwned { run_id: id } if id == run_id));
    transaction.rollback().await.unwrap();

    let stored = row(&fixture.pool, run_id).await;
    assert!(stored.final_sha.is_none());
    fixture.close().await;
}
