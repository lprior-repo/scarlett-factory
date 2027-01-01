use std::error::Error;

use scarlett_runtime::run_start::lineage::{
    PendingAttemptIdentity, bind_initial_attempt, ensure_schema_in, lock_pending_attempt,
};
use sqlx::{PgPool, Postgres, Transaction};

#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod factory_schema;

type TestResult = Result<(), Box<dyn Error>>;
const ORG: &str = "org-lineage";
const PROJECT: &str = "project-lineage";
const ITEM: &str = "item-lineage";
const PARENT: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER_PARENT: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

async fn schema_setup(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        "CREATE TABLE factory_pending_starts (
            id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
            binding_id text NOT NULL, kickoff_key text NOT NULL, message text, status text NOT NULL,
            attempts integer NOT NULL, claim_generation bigint NOT NULL DEFAULT 0,
            available_at timestamptz NOT NULL, lease_owner text, lease_expires_at timestamptz,
            failure_code text, last_error text,
            work_item_generation bigint, observed_parent text, attempt_ordinal bigint,
            created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(
        "CREATE TABLE factory_run_bindings (
            id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
            work_item_id text NOT NULL, status text NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    let mut tx = pool.begin().await?;
    ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

fn identity(
    pending_id: &str,
    binding_owner: &str,
    claim_generation: i64,
) -> PendingAttemptIdentity {
    PendingAttemptIdentity {
        pending_start_id: pending_id.to_owned(),
        org_id: ORG.to_owned(),
        factory_project_id: PROJECT.to_owned(),
        work_item_id: ITEM.to_owned(),
        lease_owner: binding_owner.to_owned(),
        claim_generation,
    }
}

async fn insert_attempt(
    pool: &PgPool,
    pending_id: &str,
    binding_id: &str,
    marker_generation: Option<i64>,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, status)
         VALUES ($1::uuid, $2, $3, $4, 'active')",
    )
    .bind(binding_id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(ITEM)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts
         (id, org_id, factory_project_id, binding_id, kickoff_key, status, attempts,
          available_at, lease_owner, claim_generation, lease_expires_at, created_at, updated_at,
          work_item_generation, observed_parent, attempt_ordinal)
         VALUES ($1::uuid, $2, $3, $4, 'kickoff', 'leased', 1,
                 now(), 'owner', 7, now() + interval '10 minutes', now(), now(), $5, NULL, NULL)",
    )
    .bind(pending_id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(binding_id)
    .bind(marker_generation)
    .execute(pool)
    .await?;
    Ok(())
}

async fn begin(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    pool.begin().await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn binds_actual_parent_and_locks_only_the_fenced_durable_generation() -> TestResult {
    let url = factory_schema::disposable_test_url()?;
    crate::support::with_scratch_database_at(&url, "SELECT 1", |pool| async move {
        schema_setup(&pool).await?;
        let pending_id = uuid(1);
        let binding_id = uuid(2);
        insert_attempt(&pool, &pending_id, &binding_id, Some(1)).await?;
        let identity = identity(&pending_id, "owner", 7);

        let mut tx = begin(&pool).await?;
        assert!(bind_initial_attempt(&mut tx, &identity, PARENT, 1).await?);
        let lineage = lock_pending_attempt(&mut tx, &identity)
            .await?
            .ok_or("lease lost")?;
        assert_eq!(lineage.work_item_generation, 1);
        assert_eq!(lineage.observed_parent, PARENT);
        assert_eq!(lineage.attempt_ordinal, 1);
        assert!(!bind_initial_attempt(&mut tx, &identity, OTHER_PARENT, 1).await?);
        tx.commit().await?;

        let next_identity = PendingAttemptIdentity {
            claim_generation: 8,
            ..identity.clone()
        };
        sqlx::query(
            "UPDATE factory_pending_starts SET claim_generation = 8,
                 lease_expires_at = now() + interval '10 minutes' WHERE id = $1::uuid",
        )
        .bind(&pending_id)
        .execute(&pool)
        .await?;
        let mut tx = begin(&pool).await?;
        assert!(lock_pending_attempt(&mut tx, &identity).await?.is_none());
        let lineage = lock_pending_attempt(&mut tx, &next_identity)
            .await?
            .ok_or("lease lost")?;
        assert_eq!(lineage.work_item_generation, 1);
        assert_eq!(lineage.observed_parent, PARENT);
        assert_eq!(lineage.attempt_ordinal, 1);
        tx.rollback().await?;
        Ok::<(), Box<dyn Error>>(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn ambiguous_older_lineage_cannot_be_bound_or_locked() -> TestResult {
    let url = factory_schema::disposable_test_url()?;
    crate::support::with_scratch_database_at(&url, "SELECT 1", |pool| async move {
        schema_setup(&pool).await?;
        let pending_id = uuid(11);
        let binding_id = uuid(12);
        insert_attempt(&pool, &pending_id, &binding_id, None).await?;
        let identity = identity(&pending_id, "owner", 7);
        let mut tx = begin(&pool).await?;
        assert!(!bind_initial_attempt(&mut tx, &identity, PARENT, 1).await?);
        assert!(lock_pending_attempt(&mut tx, &identity).await?.is_none());
        tx.rollback().await?;
        Ok::<(), Box<dyn Error>>(())
    })
    .await
}
