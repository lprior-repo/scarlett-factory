#[allow(dead_code)]
#[path = "support/mod.rs"]
mod support;

use scarlett_core::contracts::factory_dispatch_policy::{DispatchLimits, SlotsInUse};
use scarlett_runtime::pg::factory_dispatch_cycle::{CycleLease, claim_cycle, claim_cycle_with_limits};
use scarlett_runtime::pg::factory_dispatch_leases::claim_generation;
use sqlx::PgPool;
use std::error::Error;
use std::time::{SystemTime, UNIX_EPOCH};
use support::factory_schema::{drop_factory_schema, fresh_factory_pool};

type TestResult = Result<(), Box<dyn Error>>;

const LEASE: i64 = 30_000;
const PENDING_ID: &str = "00000000-0000-4000-8000-000000000001";
const DECISION_ID: &str = "00000000-0000-4000-8000-000000000002";

fn wall_clock_ms() -> Result<i64, Box<dyn Error>> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

async fn seed(pool: &PgPool, available_ms: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
            available_at, created_at, updated_at)
         VALUES ($1::uuid, 'org-1', 'proj-1', 'binding-1', 'kick-1', 'hello', 'pending', 0,
                 to_timestamp($2::float8 / 1000::float8), to_timestamp($2::float8 / 1000::float8),
                 to_timestamp($2::float8 / 1000::float8))",
    )
    .bind(PENDING_ID)
    .bind(available_ms as f64)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (
            id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain,
            decision, status, attempts, available_at, created_at, updated_at)
         VALUES ($1::uuid, 'org-1', 'proj-1', 'eval-1', 'key-1', '[\"x\"]'::jsonb,
                 '{\"type\": \"invokeSkill\"}'::jsonb, 'pending', 0,
                 to_timestamp($2::float8 / 1000::float8), to_timestamp($2::float8 / 1000::float8),
                 to_timestamp($2::float8 / 1000::float8))",
    )
    .bind(DECISION_ID)
    .bind(available_ms as f64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Lease-relevant columns: (status, attempts, claim_generation, lease_owner).
async fn lease_state(
    pool: &PgPool,
    table: &str,
    id: &str,
) -> Result<(String, i32, i64, Option<String>), sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT status, attempts, claim_generation, lease_owner FROM {table} WHERE id = $1::uuid"
    ))
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn concurrent_claims_leave_the_reserved_slot_for_improvement() -> TestResult {
    let (pool, schema) = fresh_factory_pool("capacity-race").await?;
    sqlx::raw_sql("CREATE TABLE factory_board_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, metadata jsonb); CREATE TABLE factory_run_bindings (id text PRIMARY KEY, org_id text, factory_project_id text, work_item_id text)").execute(&pool).await?;
    let now = wall_clock_ms()?;
    sqlx::raw_sql("INSERT INTO factory_board_items VALUES ('10000000-0000-4000-8000-000000000001','org-1','proj-1','{\"flowItem\":\"feature\"}'), ('10000000-0000-4000-8000-000000000002','org-1','proj-1','{\"flowItem\":\"feature\"}'), ('10000000-0000-4000-8000-000000000003','org-1','proj-1','{\"flowItem\":\"improvement\"}'); INSERT INTO factory_run_bindings VALUES ('a','org-1','proj-1','10000000-0000-4000-8000-000000000001'), ('b','org-1','proj-1','10000000-0000-4000-8000-000000000002'), ('c','org-1','proj-1','10000000-0000-4000-8000-000000000003'); INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,available_at,created_at,updated_at) VALUES ('20000000-0000-4000-8000-000000000001','org-1','proj-1','a','a','start','pending',0,now(),now(),now()), ('20000000-0000-4000-8000-000000000002','org-1','proj-1','b','b','start','pending',0,now(),now(),now());").execute(&pool).await?;
    let limits = DispatchLimits { max_in_flight: 2, max_interactive_in_flight: 0 };
    let lease = |owner| CycleLease { owner_id: owner, now_ms: now + 1000, lease_expires_at_ms: now + LEASE };
    let (a, b) = tokio::join!(claim_cycle_with_limits(&pool, lease("a"), SlotsInUse::default(), limits), claim_cycle_with_limits(&pool, lease("b"), SlotsInUse::default(), limits));
    assert_eq!(a?.pending_starts.len() + b?.pending_starts.len(), 1);
    let waiting: (String, i32) = sqlx::query_as("SELECT status,attempts FROM factory_pending_starts WHERE status='pending'").fetch_one(&pool).await?;
    assert_eq!(waiting, ("pending".into(), 0));
    sqlx::query("INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,available_at,created_at,updated_at) VALUES ('20000000-0000-4000-8000-000000000003','org-1','proj-1','c','c','start','pending',0,now(),now(),now())").execute(&pool).await?;
    let improvement = claim_cycle_with_limits(&pool, lease("c"), SlotsInUse::default(), limits).await?;
    assert_eq!(improvement.pending_starts.len(), 1);
    assert_eq!(improvement.pending_starts[0].binding_id, "c");
    drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn later_stage_failure_rolls_back_every_earlier_stage_lease() -> TestResult {
    let (pool, schema) = fresh_factory_pool("cycle-atomic").await?;
    sqlx::raw_sql("CREATE TABLE factory_board_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, metadata jsonb); CREATE TABLE factory_run_bindings (id text PRIMARY KEY, org_id text, factory_project_id text, work_item_id text)").execute(&pool).await?;
    let now_ms = wall_clock_ms()?;
    seed(&pool, now_ms - 1_000).await?;
    // The pending-start stage runs first and leases its row; the automated stage then
    // fails inside the database. Nothing from the cycle may stay leased.
    sqlx::raw_sql(
        "CREATE FUNCTION reject_decision_claim() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'injected decision claim failure'; END $$;
         CREATE TRIGGER reject_decision_claim BEFORE UPDATE ON factory_deferred_decisions
         FOR EACH ROW EXECUTE FUNCTION reject_decision_claim();",
    )
    .execute(&pool)
    .await?;
    let lease = CycleLease {
        owner_id: "replica-a",
        now_ms,
        lease_expires_at_ms: now_ms + LEASE,
    };

    let failed = claim_cycle(&pool, lease, SlotsInUse::default()).await;
    assert!(failed.is_err(), "the injected stage failure must surface");

    let pending = lease_state(&pool, "factory_pending_starts", PENDING_ID).await?;
    assert_eq!(
        pending,
        ("pending".to_owned(), 0, 0, None),
        "pending start leased by an earlier stage must be rolled back"
    );
    let decision = lease_state(&pool, "factory_deferred_decisions", DECISION_ID).await?;
    assert_eq!(decision, ("pending".to_owned(), 0, 0, None));

    // The rolled-back rows are immediately claimable again, as first claims: attempts and
    // claim generations were not burned by the failed cycle.
    sqlx::raw_sql("DROP TRIGGER reject_decision_claim ON factory_deferred_decisions")
        .execute(&pool)
        .await?;
    let claims = claim_cycle(&pool, lease, SlotsInUse::default()).await?;
    assert_eq!(claims.pending_starts.len(), 1);
    assert_eq!(claims.decisions.len(), 1);
    let pending_row = &claims.pending_starts[0];
    assert_eq!(pending_row.attempts, 1);
    assert_eq!(pending_row.claim_generation, 1);
    assert_eq!(
        pending_row
            .lease_owner
            .as_deref()
            .and_then(claim_generation)
            .map(|generation| generation.get()),
        Some(1)
    );
    let decision_row = &claims.decisions[0].row;
    assert_eq!(decision_row.attempts, 1);
    assert_eq!(decision_row.claim_generation, 1);
    drop_factory_schema(pool, &schema).await
}
