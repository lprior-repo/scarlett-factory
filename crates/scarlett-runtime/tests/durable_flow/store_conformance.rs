use scarlett_runtime::api_runs::blobs::{BlobStore, RunScope};
use scarlett_runtime::flow::store::{history, runs, shard, turn, types::{Record, Save}};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "store-conformance";
const ORG: &str = "store-conformance-org";

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn open(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, PROJECT, key, "{}", 1, "{}", None).await
}

fn record(body: &str) -> Record {
    Record { origin: "engine".into(), body: body.into() }
}

async fn create_and_isolate(pool: &PgPool) -> TestResult {
    let first = open(pool, "create-first").await?;
    let second = open(pool, "create-second").await?;
    assert_ne!(first, second);
    assert_eq!(open(pool, "create-first").await?, first);
    let first_lease = crate::lease(pool, first, "suite-owner").await?;
    let second_lease = crate::lease(pool, second, "suite-owner").await?;
    assert_eq!(history::load(pool, &first_lease).await?.1, Vec::<Record>::new());
    assert_eq!(history::load(pool, &second_lease).await?.1, Vec::<Record>::new());
    Ok(())
}

async fn append_and_read(pool: &PgPool) -> TestResult {
    let run = open(pool, "append-read").await?;
    let lease = crate::lease(pool, run, "suite-owner").await?;
    let batch = Save {
        records: vec![record(r#"{"value":1}"#), record(r#"{"value":2}"#)],
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &batch).await?);
    assert!(!turn::save(pool, &lease, &batch).await?);
    let current = crate::lease(pool, run, "suite-owner").await?;
    assert_eq!(history::load(pool, &current).await?.1, batch.records);
    assert_eq!(history::tail(pool, &current, 1).await?, vec![record(r#"{"value":2}"#)]);
    assert!(history::tail(pool, &current, 3).await.is_err());
    Ok(())
}

async fn lease_exclusion(pool: &PgPool) -> TestResult {
    let run = open(pool, "lease-exclusion").await?;
    let lease = crate::lease(pool, run, "suite-owner").await?;
    assert!(shard::claim(pool, lease.shard, "other-owner", &[1], 30_000).await?.is_none());
    assert!(runs::view(pool, &scarlett_runtime::flow::store::types::ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: "other-owner".into(),
    }, run).await?.is_none());
    Ok(())
}

async fn blob_scope(pool: &PgPool) -> TestResult {
    for migration in [
        include_str!("../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../migrations/0255-api-run-changes.sql"),
    ] {
        sqlx::raw_sql(migration).execute(pool).await?;
    }
    let first = open(pool, "blob-owner").await?;
    let second = open(pool, "blob-other").await?;
    for run in [first, second] {
        sqlx::query("INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title) VALUES ($1, $2, $3, $4, 'suite')")
            .bind(ORG).bind(PROJECT).bind(run).bind([0_u8; 32].as_slice()).execute(pool).await?;
    }
    let store = BlobStore::new(pool.clone());
    let owner = RunScope::new(ORG, PROJECT, first);
    let other = RunScope::new(ORG, PROJECT, second);
    let hash = store.write(owner, b"durable blob").await?;
    assert_eq!(store.write(owner, b"durable blob").await?, hash);
    assert_eq!(store.read(owner, &hash).await?, Some(b"durable blob".to_vec()));
    assert_eq!(store.read(other, &hash).await?, None);
    store.give(owner, other, &hash).await?;
    assert_eq!(store.read(other, &hash).await?, Some(b"durable blob".to_vec()));
    sqlx::query("UPDATE public.scarlett_api_blobs SET content = $1, size = $2 WHERE hash = $3")
        .bind(b"corrupt blob".as_slice()).bind(12_i64).bind(hash.as_str()).execute(pool).await?;
    assert!(store.write(owner, b"durable blob").await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn database_store_passes_conformance_suite() -> TestResult {
    let db = crate::fixture().await?;
    create_and_isolate(&db.pool).await?;
    append_and_read(&db.pool).await?;
    lease_exclusion(&db.pool).await?;
    blob_scope(&db.pool).await?;
    Ok(())
}
