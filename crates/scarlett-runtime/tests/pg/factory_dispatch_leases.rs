use scarlett_core::contracts::factory_dispatch_cycle::Slot;
use scarlett_core::contracts::factory_dispatch_errors::FailureCode;
use scarlett_core::contracts::factory_dispatch_policy::{
    DecisionLane, DecisionProvenance, POSTPONE_MS, decision_lane,
};
use scarlett_core::contracts::factory_dispatch_policy::{IDLE_RECHECK_MS, POLL_MS, SlotsInUse};
use scarlett_runtime::pg::factory_dispatch_cycle::{
    ClaimedDecision, CycleLease, claim_cycle, cycle_delay_ms,
};
use scarlett_runtime::pg::factory_dispatch_lease_renewal::{LeaseError, with_lease};
use scarlett_runtime::pg::factory_dispatch_leases::{
    DecisionClaim, DecisionFailure, DeferredDecisionRow, LeaseClaim, LeaseIdentity,
    PendingClaimUpdate, PendingStartFailure, begin_claim_transaction, claim_deferred_decisions,
    claim_generation, claim_gitlab_authoring, claim_pending_starts, claim_pending_starts_for_org,
    claim_supported_decisions, complete_deferred_decision, complete_pending_start, defer_pending_start, delivery_generation,
    fail_deferred_decision, fail_pending_start, next_claimable_at_ms, postpone_deferred_decision,
    propose_deferred_decision, renew_deferred_decision, renew_pending_start,
    supersede_leased_decision, update_pending_claim,
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::error::Error;
#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod factory_schema;
#[path = "factory_dispatch_leases_a11_fixture.rs"]
mod a11_fixture;

type TestResult = Result<(), Box<dyn Error>>;

const T0: i64 = 1_800_000_000_000;
const LEASE: i64 = 30_000;
const ORG: &str = "org-1";
const PROJECT: &str = "proj-1";

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

struct Seed<'a> {
    n: u64,
    decision: Value,
    causal_chain: Value,
    actor: Option<Value>,
    status: &'a str,
    available_ms: i64,
}

async fn seed_decision(pool: &PgPool, seed: Seed<'_>) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (
            id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain, actor,
            decision, status, attempts, available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'eval-1', $4, $5, $6, $7, $8, 0,
                 to_timestamp($9::float8 / 1000::float8),
                 to_timestamp($10::float8 / 1000::float8),
                 to_timestamp($10::float8 / 1000::float8))",
    )
    .bind(uuid(seed.n))
    .bind(ORG)
    .bind(PROJECT)
    .bind(format!("key-{}", seed.n))
    .bind(seed.causal_chain)
    .bind(seed.actor)
    .bind(seed.decision)
    .bind(seed.status)
    .bind(seed.available_ms as f64)
    .bind((T0 + seed.n as i64) as f64)
    .execute(pool)
    .await?;
    Ok(())
}

fn identity<'a>(id: &'a str, owner: &'a str) -> LeaseIdentity<'a> {
    LeaseIdentity {
        id,
        org_id: ORG,
        factory_project_id: PROJECT,
        owner_id: owner,
    }
}

fn pending_identity<'a>(id: &'a str, owner: &'a str) -> LeaseIdentity<'a> {
    LeaseIdentity {
        id,
        org_id: ORG,
        factory_project_id: PROJECT,
        owner_id: owner,
    }
}

fn claim(owner: &str, now_ms: i64, limit: i64) -> LeaseClaim<'_> {
    LeaseClaim {
        owner_id: owner,
        now_ms,
        lease_expires_at_ms: now_ms + LEASE,
        limit,
    }
}

fn ids(rows: &[DeferredDecisionRow]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

fn root_actor() -> Value {
    json!({"type": "github", "human": true, "trusted": true, "factoryAuthored": false})
}

async fn independent_pool(schema: &str) -> Result<PgPool, Box<dyn Error>> {
    let url = factory_schema::disposable_test_url()?;
    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .after_connect(move |connection, _| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    Ok(pool)
}

#[test]
fn claim_generation_parses_monotonic_counter_before_uuid() {
    assert_eq!(
        claim_generation("owner:1:1:1:550e8400-e29b-41d4-a716-446655440000")
            .map(|generation| generation.get()),
        Some(1)
    );
    assert_eq!(
        claim_generation("owner:1:1:2:550e8400-e29b-41d4-a716-446655440000")
            .map(|generation| generation.get()),
        Some(2)
    );
    assert_eq!(
        delivery_generation("owner:1:7:2:550e8400-e29b-41d4-a716-446655440000")
            .map(|generation| generation.get()),
        Some(7)
    );

    // The pending SQL grammar is owner:attempt:claim:nonce; its owner may contain colons.
    let pending_with_colon_owner = "owner:1:1:550e8400-e29b-41d4-a716-446655440000";
    assert_eq!(
        claim_generation(pending_with_colon_owner).map(|generation| generation.get()),
        Some(1)
    );

    let pending_with_numeric_owner_suffix = "owner:1:1:2:550e8400-e29b-41d4-a716-446655440000";
    assert_eq!(
        claim_generation(pending_with_numeric_owner_suffix).map(|generation| generation.get()),
        Some(2)
    );

    // Deferred claims add delivery_generation before claim_generation.
    let deferred_with_colon_owner = "owner:region:1:7:2:550e8400-e29b-41d4-a716-446655440000";
    assert_eq!(
        claim_generation(deferred_with_colon_owner).map(|generation| generation.get()),
        Some(2)
    );
    assert_eq!(
        delivery_generation(deferred_with_colon_owner).map(|generation| generation.get()),
        Some(7)
    );

    assert_eq!(
        claim_generation("owner:not-a-number:1:550e8400-e29b-41d4-a716-446655440000"),
        None
    );
    assert_eq!(
        delivery_generation("owner:1:bad:2:550e8400-e29b-41d4-a716-446655440000"),
        None
    );
    assert_eq!(
        claim_generation("owner:0:1:550e8400-e29b-41d4-a716-446655440000"),
        None
    );
    assert_eq!(claim_generation("owner:1"), None);
}

#[tokio::test]
async fn lease_renewal_deadline_cancels_effect_if_database_call_stalls() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let completed = Arc::new(AtomicBool::new(false));
    let completed_effect = Arc::clone(&completed);
    let renew = |_expires_at: i64| async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        Ok::<bool, sqlx::Error>(true)
    };
    let effect = async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        completed_effect.store(true, Ordering::SeqCst);
        Ok::<(), sqlx::Error>(())
    };
    let started = tokio::time::Instant::now();
    let result = with_lease(120, renew, effect).await;
    assert!(matches!(result, Err(LeaseError::Lease(_))));
    assert!(!completed.load(Ordering::SeqCst));
    assert!(started.elapsed() < Duration::from_millis(230));
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn two_owners_never_claim_the_same_decision() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("two-owners").await?;
    for n in 1..=3 {
        seed_decision(
            &pool,
            Seed {
                n,
                decision: json!({"type": "invokeSkill"}),
                causal_chain: json!(["x"]),
                actor: None,
                status: "pending",
                available_ms: T0,
            },
        )
        .await?;
    }

    let first = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 2),
            lane: None,
        },
    )
    .await?;
    let second = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", T0, 5),
            lane: None,
        },
    )
    .await?;

    assert_eq!(ids(&first), vec![uuid(1), uuid(2)]);
    assert_eq!(ids(&second), vec![uuid(3)]);
    assert!(first.iter().all(|row| row.status == "leased"));
    assert!(first.iter().all(|row| row.attempts == 1));
    let first_owner = first[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;
    let first_deadline: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM lease_expires_at) * 1000)::bigint FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(&first[0].id)
    .fetch_one(&pool)
    .await?;
    assert!((first_deadline - (wall_clock_ms() + LEASE)).abs() < 5_000);
    assert!(first_owner.starts_with("owner-a:"));
    assert_eq!(
        claim_generation(first_owner).map(|generation| generation.get()),
        Some(1)
    );
    assert_eq!(first[0].lease_expires_at_ms, Some(first_deadline));
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn independent_connections_recover_and_fence_stale_host_leases() -> TestResult {
    let (first_pool, schema) = factory_schema::fresh_factory_pool("independent-fence").await?;
    let second_pool = independent_pool(&schema).await?;
    let now = wall_clock_ms();
    seed_decision(
        &first_pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;
    seed_pending_start(&first_pool, 2, now - 1_000).await?;

    let ahead_host_now = now + 120_000;
    let decision_a = claim_deferred_decisions(
        &first_pool,
        DecisionClaim {
            lease: claim("host-a-process-1", ahead_host_now, 1),
            lane: None,
        },
    )
    .await?;
    let pending_a = claim_pending_starts(
        &first_pool,
        claim("host-a-process-1", ahead_host_now, 1),
    )
    .await?;
    assert_eq!(decision_a.len(), 1);
    assert_eq!(pending_a.len(), 1);
    let decision_a_expiry = decision_a[0]
        .lease_expires_at_ms
        .ok_or("first decision expiry missing")?;
    let pending_a_expiry = pending_a[0]
        .lease_expires_at_ms
        .ok_or("first pending-start expiry missing")?;
    assert!((decision_a_expiry - (wall_clock_ms() + LEASE)).abs() < 5_000);
    assert!((pending_a_expiry - (wall_clock_ms() + LEASE)).abs() < 5_000);
    let decision_a_token = decision_a[0]
        .lease_owner
        .as_deref()
        .ok_or("first decision lease token missing")?
        .to_owned();
    let pending_a_token = pending_a[0]
        .lease_owner
        .as_deref()
        .ok_or("first pending-start lease token missing")?
        .to_owned();

    for table in ["factory_deferred_decisions", "factory_pending_starts"] {
        sqlx::query(&format!(
            "UPDATE {table} SET lease_expires_at = clock_timestamp() - interval '1 second'"
        ))
        .execute(&first_pool)
        .await?;
    }

    let recovered_at = wall_clock_ms() - 120_000;
    let decision_b = claim_deferred_decisions(
        &second_pool,
        DecisionClaim {
            lease: claim("host-b-process-1", recovered_at, 1),
            lane: None,
        },
    )
    .await?;
    let pending_b =
        claim_pending_starts(&second_pool, claim("host-b-process-1", recovered_at, 1)).await?;
    assert_eq!(decision_b.len(), 1);
    assert_eq!(pending_b.len(), 1);
    assert_eq!(decision_b[0].claim_generation, decision_a[0].claim_generation + 1);
    assert_eq!(pending_b[0].claim_generation, pending_a[0].claim_generation + 1);
    assert!(
        decision_b[0].lease_expires_at_ms.ok_or("recovered decision expiry missing")?
            >= wall_clock_ms() + LEASE - 5_000
    );
    assert!(
        pending_b[0].lease_expires_at_ms.ok_or("recovered pending expiry missing")?
            >= wall_clock_ms() + LEASE - 5_000
    );
    let decision_b_token = decision_b[0]
        .lease_owner
        .as_deref()
        .ok_or("recovered decision lease token missing")?
        .to_owned();
    let pending_b_token = pending_b[0]
        .lease_owner
        .as_deref()
        .ok_or("recovered pending-start lease token missing")?
        .to_owned();
    let renew_at = wall_clock_ms();

    assert!(!renew_deferred_decision(
        &first_pool,
        identity(&uuid(1), &decision_a_token),
        renew_at + LEASE,
        renew_at,
    )
    .await?);
    assert!(complete_deferred_decision(
        &first_pool,
        identity(&uuid(1), &decision_a_token),
        renew_at,
    )
    .await?
    .is_none());
    assert!(!renew_pending_start(
        &first_pool,
        pending_identity(&uuid(2), &pending_a_token),
        renew_at + LEASE,
        renew_at,
    )
    .await?);
    assert!(complete_pending_start(
        &first_pool,
        pending_identity(&uuid(2), &pending_a_token),
        renew_at,
    )
    .await?
    .is_none());
    assert!(renew_deferred_decision(
        &second_pool,
        identity(&uuid(1), &decision_b_token),
        renew_at + LEASE,
        renew_at,
    )
    .await?);
    let deferred_recovered_expiry: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM lease_expires_at) * 1000)::bigint FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .fetch_one(&second_pool)
    .await?;
    assert!(
        deferred_recovered_expiry >= wall_clock_ms() + LEASE - 5_000,
        "recovered renewal must preserve a full lease window despite host clock skew"
    );
    assert!(renew_pending_start(
        &second_pool,
        pending_identity(&uuid(2), &pending_b_token),
        renew_at + LEASE,
        renew_at,
    )
    .await?);
    let pending_recovered_expiry: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM lease_expires_at) * 1000)::bigint FROM factory_pending_starts WHERE id = $1::uuid",
    )
    .bind(uuid(2))
    .fetch_one(&second_pool)
    .await?;
    assert!(
        pending_recovered_expiry >= wall_clock_ms() + LEASE - 5_000,
        "pending-start renewal must preserve a full lease window despite host clock skew"
    );
    assert!(complete_deferred_decision(
        &second_pool,
        identity(&uuid(1), &decision_b_token),
        wall_clock_ms(),
    )
    .await?
    .is_some());
    assert!(complete_pending_start(
        &second_pool,
        pending_identity(&uuid(2), &pending_b_token),
        wall_clock_ms(),
    )
    .await?
    .is_some());

    assert!(complete_deferred_decision(
        &first_pool,
        identity(&uuid(1), &decision_a_token),
        wall_clock_ms(),
    )
    .await?
    .is_none());
    assert!(complete_pending_start(
        &first_pool,
        pending_identity(&uuid(2), &pending_a_token),
        wall_clock_ms(),
    )
    .await?
    .is_none());

    second_pool.close().await;
    factory_schema::drop_factory_schema(first_pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn expired_lease_is_reclaimed_and_old_owner_is_fenced() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("expired-lease").await?;
    let now = wall_clock_ms();
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;
    let id = uuid(1);
    let first = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&first), vec![id.clone()]);

    let early = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", now + LEASE - 1, 1),
            lane: None,
        },
    )
    .await?;
    assert!(early.is_empty(), "a live lease must not be taken");

    sqlx::query(
        "UPDATE factory_deferred_decisions SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let reclaimed_at = wall_clock_ms();
    let reclaimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", reclaimed_at, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&reclaimed), vec![id.clone()]);
    assert_eq!(reclaimed[0].attempts, 2);
    let reclaimed_owner = reclaimed[0]
        .lease_owner
        .as_deref()
        .ok_or("reclaim token missing")?;
    assert!(reclaimed_owner.starts_with("owner-b:"));
    assert_eq!(
        claim_generation(reclaimed_owner).map(|generation| generation.get()),
        Some(2)
    );

    let stale_owner = first[0]
        .lease_owner
        .as_deref()
        .ok_or("old claim token missing")?;
    let stale = identity(&id, stale_owner);
    assert!(!renew_deferred_decision(&pool, stale, reclaimed_at + LEASE, reclaimed_at).await?);
    assert!(
        complete_deferred_decision(&pool, stale, wall_clock_ms())
            .await?
            .is_none()
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn two_workers_computing_the_same_result_only_accept_the_current_generation() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("same-result-fenced-worker").await?;
    let now = wall_clock_ms();
    let action = a11_fixture::authorized_action();
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: action.clone(),
            causal_chain: json!(["a11"]),
            actor: Some(root_actor()),
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;

    let first = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("worker-a", now, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].decision, action);
    let result_a = a11_fixture::compute_authorized_action(&first[0].decision)?;

    sqlx::query(
        "UPDATE factory_deferred_decisions SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1::uuid",
    )
    .bind(&first[0].id)
    .execute(&pool)
    .await?;
    let second = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("worker-b", wall_clock_ms(), 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].decision, action);
    assert_eq!(second[0].attempts, 2);
    assert_eq!(second[0].claim_generation, 2);
    let result_b = a11_fixture::compute_authorized_action(&second[0].decision)?;
    assert_eq!(result_a, result_b);
    assert_eq!(result_a, json!({"stdout": "5", "value": 5}));

    let stale_identity = identity(
        &first[0].id,
        first[0].lease_owner.as_deref().ok_or("first claim token missing")?,
    );
    assert!(
        complete_deferred_decision(&pool, stale_identity, wall_clock_ms())
            .await?
            .is_none(),
        "matching output content must not let the stale generation settle"
    );

    let current_identity = identity(
        &second[0].id,
        second[0]
            .lease_owner
            .as_deref()
            .ok_or("second claim token missing")?,
    );
    let settled_at = wall_clock_ms();
    let accepted = complete_deferred_decision(&pool, current_identity, settled_at).await?;
    assert_eq!(accepted.as_ref().map(|row| row.status.as_str()), Some("succeeded"));
    assert_eq!(accepted.as_ref().map(|row| row.decision.clone()), Some(action));
    assert!(
        complete_deferred_decision(&pool, current_identity, settled_at)
            .await?
            .is_none(),
        "a completed result cannot be accepted a second time"
    );

    let (status, attempts, generation, owner) = sqlx::query_as::<
        _,
        (String, i32, i64, Option<String>),
    >(
        "SELECT status, attempts, claim_generation, lease_owner
         FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "succeeded");
    assert_eq!(attempts, 2);
    assert_eq!(generation, 2);
    assert_eq!(owner, None);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn same_worker_reacquisition_fences_previous_deferred_and_pending_tokens() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("same-worker-reclaim").await?;
    let now = wall_clock_ms();
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;
    seed_pending_start(&pool, 2, now - 1_000).await?;

    let first_decision = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    let first_pending = claim_pending_starts(&pool, claim("owner-a", now, 1)).await?;
    let stale_decision = first_decision[0]
        .lease_owner
        .as_deref()
        .ok_or("first decision token missing")?;
    let stale_pending = first_pending[0]
        .lease_owner
        .as_deref()
        .ok_or("first pending token missing")?;
    assert_eq!(
        claim_generation(stale_decision).map(|generation| generation.get()),
        Some(1)
    );
    assert_eq!(
        claim_generation(stale_pending).map(|generation| generation.get()),
        Some(1)
    );

    for table in ["factory_deferred_decisions", "factory_pending_starts"] {
        sqlx::query(&format!(
            "UPDATE {table} SET lease_expires_at = clock_timestamp() - interval '1 second'"
        ))
        .execute(&pool)
        .await?;
    }
    let reclaimed_at = wall_clock_ms();
    let reclaimed_decision = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", reclaimed_at, 1),
            lane: None,
        },
    )
    .await?;
    let reclaimed_pending = claim_pending_starts(&pool, claim("owner-a", reclaimed_at, 1)).await?;
    let current_decision = reclaimed_decision[0]
        .lease_owner
        .as_deref()
        .ok_or("reclaimed decision token missing")?;
    let current_pending = reclaimed_pending[0]
        .lease_owner
        .as_deref()
        .ok_or("reclaimed pending token missing")?;
    assert_ne!(current_decision, stale_decision);
    assert_ne!(current_pending, stale_pending);
    assert_eq!(
        claim_generation(current_decision).map(|generation| generation.get()),
        Some(2)
    );
    assert_eq!(
        claim_generation(current_pending).map(|generation| generation.get()),
        Some(2)
    );

    assert!(
        !renew_deferred_decision(
            &pool,
            identity(&uuid(1), stale_decision),
            reclaimed_at + LEASE,
            reclaimed_at,
        )
        .await?
    );
    assert!(
        complete_deferred_decision(&pool, identity(&uuid(1), stale_decision), wall_clock_ms())
            .await?
            .is_none()
    );
    assert!(
        complete_pending_start(&pool, pending_identity(&uuid(2), stale_pending), wall_clock_ms())
            .await?
            .is_none()
    );
    let settle_at = wall_clock_ms();
    assert!(
        complete_deferred_decision(&pool, identity(&uuid(1), current_decision), settle_at)
            .await?
            .is_some()
    );
    assert!(
        complete_pending_start(
            &pool,
            pending_identity(&uuid(2), current_pending),
            settle_at
        )
        .await?
        .is_some()
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn retryable_failure_waits_for_available_at_and_advances_generation() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("retry-wait").await?;
    let now = T0;
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: T0,
        },
    )
    .await?;
    let id = uuid(1);
    let original = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;

    let retry_at = T0 + 60_000;
    let owner_a = original[0]
        .lease_owner
        .as_deref()
        .ok_or("owner-a claim token missing")?;
    assert_eq!(
        delivery_generation(owner_a).map(|generation| generation.get()),
        Some(0)
    );
    assert_eq!(
        claim_generation(owner_a).map(|generation| generation.get()),
        Some(original[0].claim_generation)
    );
    let failed = fail_deferred_decision(
        &pool,
        identity(&id, owner_a),
        DecisionFailure {
            terminal: false,
            advance_delivery_generation: true,
            available_at_ms: retry_at,
            last_error: Some("transport reset"),
            failure_code: Some(FailureCode::RunIncomplete.as_str()),
            now_ms: T0 + 1,
        },
    )
    .await?
    .ok_or("owner-a must still hold the lease")?;
    assert_eq!(failed.status, "retry");
    assert_eq!(failed.delivery_generation, 1);
    assert_eq!(failed.failure_occurrence, 0);
    assert_eq!(failed.last_error.as_deref(), Some("transport reset"));
    assert_eq!(failed.lease_owner, None);
    assert_eq!(failed.available_at_ms, retry_at);

    assert_eq!(next_claimable_at_ms(&pool).await?, Some(retry_at));
    let too_early = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", retry_at - 1, 1),
            lane: None,
        },
    )
    .await?;
    assert!(too_early.is_empty());

    let retried = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", retry_at, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&retried), vec![id.clone()]);
    assert_eq!(retried[0].attempts, 2);
    assert_eq!(
        claim_generation(
            retried[0]
                .lease_owner
                .as_deref()
                .ok_or("retry token missing")?
        )
        .map(|generation| generation.get()),
        Some(2)
    );
    assert_eq!(
        retried[0].last_error, None,
        "a fresh claim clears the last error"
    );
    assert_eq!(retried[0].failure_code, None);

    let terminal = fail_deferred_decision(
        &pool,
        identity(
            &id,
            retried[0]
                .lease_owner
                .as_deref()
                .ok_or("retry token missing")?,
        ),
        DecisionFailure {
            terminal: true,
            advance_delivery_generation: false,
            available_at_ms: retry_at,
            last_error: Some("giving up"),
            failure_code: None,
            now_ms: retry_at + 1,
        },
    )
    .await?
    .ok_or("owner-a must still hold the lease")?;
    assert_eq!(terminal.status, "failed");
    assert_eq!(
        terminal.delivery_generation, 1,
        "completed work is not redelivered"
    );
    assert_eq!(terminal.failure_occurrence, 1);
    assert_eq!(terminal.completed_at_ms, Some(retry_at + 1));
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn postpone_hands_back_without_counting_an_attempt() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("postpone").await?;
    let now = T0;
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "sendMessage"}),
            causal_chain: json!([]),
            actor: Some(root_actor()),
            status: "pending",
            available_ms: T0,
        },
    )
    .await?;
    let id = uuid(1);
    let first = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    let postponed = postpone_deferred_decision(
        &pool,
        identity(
            &id,
            first[0]
                .lease_owner
                .as_deref()
                .ok_or("claim token missing")?,
        ),
        T0 + POSTPONE_MS,
        T0 + 5,
    )
    .await?
    .ok_or("owner-a must still hold the lease")?;
    assert_eq!(postponed.status, "pending");
    assert_eq!(postponed.attempts, 0);
    assert_eq!(postponed.lease_owner, None);
    assert_eq!(postponed.available_at_ms, T0 + POSTPONE_MS);
    let reclaimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0 + POSTPONE_MS, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(
        claim_generation(
            reclaimed[0]
                .lease_owner
                .as_deref()
                .ok_or("postpone reclaim token missing")?
        )
        .map(|generation| generation.get()),
        Some(2)
    );
    assert_eq!(postponed.last_error, None);
    factory_schema::drop_factory_schema(pool, &schema).await
}

fn captured_lane_cases() -> Result<Vec<Value>, Box<dyn Error>> {
    let capture: Value = serde_json::from_str(include_str!(
        "../../../scarlett-core/tests/contracts/parity/dispatch_lanes.json"
    ))?;
    let cases = capture["cases"]
        .as_array()
        .ok_or("capture has no cases")?
        .clone();
    if Some(cases.len() as u64) != capture["case_count"].as_u64() {
        return Err("captured case_count does not match its cases".into());
    }
    Ok(cases)
}

fn captured_lane(name: &str) -> Result<DecisionLane, String> {
    match name {
        "interactive" => Ok(DecisionLane::Interactive),
        "automated" => Ok(DecisionLane::Automated),
        "bookkeeping" => Ok(DecisionLane::Bookkeeping),
        other => Err(format!("unknown captured lane {other}")),
    }
}

fn captured_provenance(actor: Option<&Value>, causal: &Value) -> DecisionProvenance {
    let field = |name: &str| actor.and_then(|actor| actor.get(name));
    DecisionProvenance {
        github_actor: field("type") == Some(&json!("github")),
        human: field("human") == Some(&json!(true)),
        trusted: field("trusted") == Some(&json!(true)),
        factory_authored: field("factoryAuthored") != Some(&json!(false)),
        root_event: causal.as_array().is_some_and(Vec::is_empty),
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn lane_predicates_agree_with_captured_original_lanes() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("lanes").await?;
    let cases = captured_lane_cases()?;
    let mut expected_by_lane: Vec<(DecisionLane, Vec<String>)> = vec![
        (DecisionLane::Interactive, Vec::new()),
        (DecisionLane::Automated, Vec::new()),
        (DecisionLane::Bookkeeping, Vec::new()),
    ];
    for (index, case) in cases.iter().enumerate() {
        let n = index as u64 + 1;
        let decision = &case["decision"];
        let actor = Some(&case["actor"]).filter(|actor| !actor.is_null());
        let causal = &case["causalChain"];
        let expected = captured_lane(case["lane"].as_str().ok_or("case has no lane")?)?;
        let contract = decision_lane(
            decision["type"].as_str().ok_or("decision has no type")?,
            decision["idleBehavior"].as_str(),
            &captured_provenance(actor, causal),
        );
        assert_eq!(contract, expected, "contract lane for captured case {n}");
        expected_by_lane
            .iter_mut()
            .find(|(lane, _)| *lane == expected)
            .ok_or("lane missing from table")?
            .1
            .push(uuid(n));
        seed_decision(
            &pool,
            Seed {
                n,
                decision: decision.clone(),
                causal_chain: causal.clone(),
                actor: actor.cloned(),
                status: "pending",
                available_ms: T0,
            },
        )
        .await?;
    }

    for (lane, mut want) in expected_by_lane {
        let claimed = claim_deferred_decisions(
            &pool,
            DecisionClaim {
                lease: claim("owner-a", T0, cases.len() as i64),
                lane: Some(lane),
            },
        )
        .await?;
        let mut got = ids(&claimed);
        got.sort();
        want.sort();
        assert_eq!(
            got, want,
            "SQL lane {lane:?} must match the captured original"
        );
        for row in &claimed {
            supersede_leased_decision(
                &pool,
                identity(
                    &row.id,
                    row.lease_owner.as_deref().ok_or("claim token missing")?,
                ),
                T0 + 1,
            )
            .await?
            .ok_or("owner-a holds each claimed row")?;
        }
    }
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn wrong_owner_cannot_renew_or_settle_and_completion_is_recorded() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fencing").await?;
    let now = wall_clock_ms();
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;
    let id = uuid(1);
    let claimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    let owner_a = claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;
    let wrong_owner = "owner-b:1:0:1:00000000-0000-4000-8000-000000000003";

    assert!(!renew_deferred_decision(&pool, identity(&id, wrong_owner), now + LEASE, now).await?);
    assert!(
        complete_deferred_decision(&pool, identity(&id, wrong_owner), now)
            .await?
            .is_none()
    );
    let renewal_now = wall_clock_ms();
    assert!(renew_deferred_decision(&pool, identity(&id, owner_a), renewal_now + 2 * LEASE, renewal_now).await?);

    let completed_at = wall_clock_ms();
    let done = complete_deferred_decision(&pool, identity(&id, owner_a), completed_at)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(done.status, "succeeded");
    assert_eq!(done.lease_owner, None);
    assert_eq!(done.completed_at_ms, Some(completed_at));
    assert!(
        claim_deferred_decisions(
            &pool,
            DecisionClaim {
                lease: claim("owner-a", T0 + 10 * LEASE, 5),
                lane: None,
            },
        )
        .await?
        .is_empty()
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn proposed_decision_waits_for_approval_and_is_never_claimed() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("propose").await?;
    let now = T0;
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: T0,
        },
    )
    .await?;
    let id = uuid(1);
    let claimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    let owner = claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;
    let proposed = propose_deferred_decision(&pool, identity(&id, owner), T0 + 1)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(proposed.status, "proposed");
    assert_eq!(proposed.attempts, 0);
    assert!(
        claim_deferred_decisions(
            &pool,
            DecisionClaim {
                lease: claim("owner-b", T0 + 10 * LEASE, 5),
                lane: None,
            },
        )
        .await?
        .is_empty()
    );
    assert_eq!(next_claimable_at_ms(&pool).await?, None);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn pending_start_claims_retry_and_complete() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("pending-start").await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
            available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'binding-1', 'kick-1', 'hello', 'pending', 0,
                 to_timestamp($4::float8 / 1000::float8), to_timestamp($4::float8 / 1000::float8),
                 to_timestamp($4::float8 / 1000::float8))",
    )
    .bind(uuid(1))
    .bind(ORG)
    .bind(PROJECT)
    .bind(T0 as f64)
    .execute(&pool)
    .await?;
    let id = uuid(1);

    let started = claim_pending_starts(&pool, claim("owner-a", T0, 3)).await?;
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].attempts, 1);
    assert_eq!(started[0].message.as_deref(), Some("hello"));
    let first_token = started[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;
    assert_eq!(
        claim_generation(first_token).map(|generation| generation.get()),
        Some(started[0].claim_generation)
    );

    let retry_at = T0 + 20_000;
    let failed = fail_pending_start(
        &pool,
        pending_identity(&id, first_token),
        PendingStartFailure {
            terminal: false,
            available_at_ms: retry_at,
            now_ms: T0 + 1,
        },
    )
    .await?
    .ok_or("owner-a holds the lease")?;
    assert_eq!(failed.status, "retry");
    assert_eq!(next_claimable_at_ms(&pool).await?, Some(retry_at));
    assert!(
        claim_pending_starts(&pool, claim("owner-a", retry_at - 1, 3))
            .await?
            .is_empty()
    );

    let again = claim_pending_starts(&pool, claim("owner-a", retry_at, 3)).await?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].attempts, 2);
    let retry_token = again[0]
        .lease_owner
        .as_deref()
        .ok_or("retry token missing")?;
    assert_eq!(
        claim_generation(retry_token).map(|generation| generation.get()),
        Some(again[0].claim_generation)
    );
    assert_eq!(again[0].claim_generation, started[0].claim_generation + 1);
    assert!(retry_token.starts_with("owner-a:"));
    let sent = complete_pending_start(&pool, pending_identity(&id, retry_token), wall_clock_ms())
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(sent.status, "sent");
    assert!(
        claim_pending_starts(&pool, claim("owner-a", retry_at + LEASE, 3))
            .await?
            .is_empty()
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn pending_start_defer_releases_lease_without_consuming_attempt() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("pending-start-defer").await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
            available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'binding-1', 'kick-defer', 'hello', 'pending', 0,
                 to_timestamp($4::float8 / 1000.0), to_timestamp($4::float8 / 1000.0),
                 to_timestamp($4::float8 / 1000.0))",
    )
    .bind(uuid(2))
    .bind(ORG)
    .bind(PROJECT)
    .bind(T0 as f64)
    .execute(&pool)
    .await?;
    let id = uuid(2);
    let started = claim_pending_starts(&pool, claim("owner-a", T0, 3)).await?;
    assert_eq!(started[0].attempts, 1);
    let token = started[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;
    let defer_until = T0 + 5_000;
    let wrong_token = "owner-b:1:1:1:00000000-0000-4000-8000-000000000003";
    let (wrong_owner, owner) = tokio::join!(
        defer_pending_start(&pool, identity(&id, wrong_token), defer_until, T0 + 1),
        defer_pending_start(&pool, pending_identity(&id, token), defer_until, T0 + 1),
    );
    assert!(!wrong_owner?);
    assert!(owner?);
    let row = sqlx::query_as::<_, (String, i32, i64)>(
        "SELECT status, attempts, (extract(epoch FROM available_at) * 1000)::bigint
         FROM factory_pending_starts WHERE id=$1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row, ("pending".to_owned(), 0, defer_until));
    assert!(
        claim_pending_starts(&pool, claim("owner-a", defer_until - 1, 3))
            .await?
            .is_empty()
    );
    let retried = claim_pending_starts(&pool, claim("owner-a", defer_until, 3)).await?;
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].attempts, 1);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn expired_pending_start_reclaim_fences_late_owner_and_settles_once() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("pending-start-reclaim").await?;
    let owner_a_claimed_at = wall_clock_ms();
    let owner_a_lease_expires_at = owner_a_claimed_at + LEASE;
    seed_pending_start(&pool, 3, owner_a_claimed_at - 1_000).await?;
    let id = uuid(3);

    let owner_a = claim_pending_starts(
        &pool,
        LeaseClaim {
            owner_id: "owner-a",
            now_ms: owner_a_claimed_at,
            lease_expires_at_ms: owner_a_lease_expires_at,
            limit: 1,
        },
    )
    .await?;
    assert_eq!(owner_a.len(), 1);
    assert_eq!(owner_a[0].id, id);
    assert_eq!(
        owner_a[0]
            .lease_owner
            .as_deref()
            .and_then(|owner| claim_generation(owner).map(|g| g.get())),
        Some(owner_a[0].claim_generation)
    );
    assert_eq!(owner_a[0].claim_generation, 1);
    assert_eq!(owner_a[0].status, "leased");
    assert_eq!(owner_a[0].attempts, 1);
    assert_eq!(owner_a[0].binding_id, "binding-1");
    assert!(
        owner_a[0]
            .lease_owner
            .as_deref()
            .is_some_and(|owner| owner.starts_with("owner-a:"))
    );

    assert!(
        claim_pending_starts(
            &pool,
            LeaseClaim {
                owner_id: "owner-b",
                now_ms: owner_a_lease_expires_at - 1,
                lease_expires_at_ms: owner_a_lease_expires_at + LEASE,
                limit: 1,
            },
        )
        .await?
        .is_empty()
    );
    sqlx::query(
        "UPDATE factory_pending_starts SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await?;

    let owner_b_claimed_at = wall_clock_ms();
    let owner_b_lease_expires_at = owner_b_claimed_at + LEASE;
    let owner_b = claim_pending_starts(
        &pool,
        LeaseClaim {
            owner_id: "owner-b",
            now_ms: owner_b_claimed_at,
            lease_expires_at_ms: owner_b_lease_expires_at,
            limit: 1,
        },
    )
    .await?;
    assert_eq!(owner_b.len(), 1);
    assert_eq!(owner_b[0].id, id);
    assert_eq!(owner_b[0].org_id, ORG);
    assert_eq!(owner_b[0].factory_project_id, PROJECT);
    assert_eq!(owner_b[0].binding_id, "binding-1");
    assert_eq!(owner_b[0].status, "leased");
    assert_eq!(owner_b[0].attempts, 2);
    assert!(
        owner_b[0]
            .lease_owner
            .as_deref()
            .is_some_and(|owner| owner.starts_with("owner-b:"))
    );
    assert_eq!(
        owner_b[0]
            .lease_owner
            .as_deref()
            .and_then(|owner| claim_generation(owner).map(|g| g.get())),
        Some(owner_b[0].claim_generation)
    );
    assert_eq!(owner_b[0].claim_generation, owner_a[0].claim_generation + 1);

    let owner_a_token = owner_a[0]
        .lease_owner
        .as_deref()
        .ok_or("owner-a lease token missing")?;
    let owner_b_token = owner_b[0]
        .lease_owner
        .as_deref()
        .ok_or("owner-b lease token missing")?;
    let owner_a_identity = identity(&id, owner_a_token);
    let owner_b_identity = identity(&id, owner_b_token);
    assert!(
        !renew_pending_start(
            &pool,
            owner_a_identity,
            owner_b_lease_expires_at + LEASE,
            owner_b_claimed_at
        )
        .await?
    );
    assert!(
        renew_pending_start(
            &pool,
            owner_b_identity,
            owner_b_claimed_at + 2 * LEASE,
            owner_b_claimed_at
        )
        .await?
    );
    assert!(
        complete_pending_start(&pool, owner_a_identity, wall_clock_ms())
            .await?
            .is_none()
    );
    assert!(
        fail_pending_start(
            &pool,
            owner_a_identity,
            PendingStartFailure {
                terminal: true,
                available_at_ms: owner_b_lease_expires_at + LEASE,
                now_ms: wall_clock_ms(),
            },
        )
        .await?
        .is_none()
    );

    let mut tx = begin_claim_transaction(&pool).await?;
    assert!(
        !update_pending_claim(
            &mut tx,
            owner_a_identity,
            "binding-1",
            1,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    assert!(
        !update_pending_claim(
            &mut tx,
            owner_b_identity,
            "other-binding",
            2,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    assert!(
        !update_pending_claim(
            &mut tx,
            owner_b_identity,
            "binding-1",
            1,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    assert!(
        !update_pending_claim(
            &mut tx,
            LeaseIdentity {
                org_id: "other-org",
                ..owner_b_identity
            },
            "binding-1",
            2,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    assert!(
        !update_pending_claim(
            &mut tx,
            LeaseIdentity {
                factory_project_id: "other-project",
                ..owner_b_identity
            },
            "binding-1",
            2,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    tx.commit().await?;

    let still_leased = sqlx::query_as::<_, (String, i32, Option<String>, String, String, String)>(
        "SELECT status, attempts, lease_owner, org_id, factory_project_id, binding_id
         FROM factory_pending_starts WHERE id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        still_leased,
        (
            "leased".to_owned(),
            2,
            Some(owner_b_token.to_owned()),
            ORG.to_owned(),
            PROJECT.to_owned(),
            "binding-1".to_owned()
        )
    );

    let mut tx = begin_claim_transaction(&pool).await?;
    assert!(
        update_pending_claim(
            &mut tx,
            owner_b_identity,
            "binding-1",
            2,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    assert!(
        !update_pending_claim(
            &mut tx,
            owner_b_identity,
            "binding-1",
            2,
            PendingClaimUpdate::Complete,
        )
        .await?
    );
    tx.commit().await?;

    let sent = sqlx::query_as::<_, (String, i32, Option<String>, String, String, String)>(
        "SELECT status, attempts, lease_owner, org_id, factory_project_id, binding_id
         FROM factory_pending_starts WHERE id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        sent,
        (
            "sent".to_owned(),
            2,
            None,
            ORG.to_owned(),
            PROJECT.to_owned(),
            "binding-1".to_owned(),
        )
    );
    assert!(
        complete_pending_start(
            &pool,
            identity(&id, "owner-b:2:2:00000000-0000-4000-8000-000000000002"),
            wall_clock_ms(),
        )
        .await?
        .is_none()
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn expired_owner_cannot_renew_past_deadline_without_takeover() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("no-takeover-expiry").await?;
    let now = wall_clock_ms();
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;
    seed_pending_start(&pool, 2, now - 1_000).await?;
    let id = uuid(1);
    let claimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&claimed), vec![id.clone()]);
    let owner = claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?
        .to_owned();
    let pending_claimed = claim_pending_starts(&pool, claim("owner-a", now, 1)).await?;
    assert_eq!(pending_claimed.len(), 1);
    let pending_owner = pending_claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("pending claim token missing")?
        .to_owned();

    for table in ["factory_deferred_decisions", "factory_pending_starts"] {
        sqlx::query(&format!(
            "UPDATE {table} SET lease_expires_at = clock_timestamp() - interval '1 second'"
        ))
        .execute(&pool)
        .await?;
    }
    let stale_now = wall_clock_ms() - 60_000;
    assert!(!renew_deferred_decision(
        &pool,
        identity(&id, &owner),
        stale_now + LEASE,
        stale_now,
    )
    .await?);
    assert!(!renew_pending_start(
        &pool,
        pending_identity(&uuid(2), &pending_owner),
        stale_now + LEASE,
        stale_now,
    )
    .await?);
    assert!(complete_deferred_decision(&pool, identity(&id, &owner), stale_now)
        .await?
        .is_none());
    assert!(complete_pending_start(
        &pool,
        pending_identity(&uuid(2), &pending_owner),
        stale_now,
    )
    .await?
    .is_none());

    let deferred_row = sqlx::query_as::<_, (String, i64, Option<String>)>(
        "SELECT status, claim_generation, lease_owner FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(deferred_row, ("leased".to_owned(), 1, Some(owner.clone())));
    let pending_row = sqlx::query_as::<_, (String, i64, Option<String>)>(
        "SELECT status, claim_generation, lease_owner FROM factory_pending_starts WHERE id = $1::uuid",
    )
    .bind(uuid(2))
    .fetch_one(&pool)
    .await?;
    assert_eq!(pending_row, ("leased".to_owned(), 1, Some(pending_owner.clone())));

    let recovery_now = wall_clock_ms();
    let recovered = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", recovery_now, 1),
            lane: None,
        },
    )
    .await?;
    let pending_recovered =
        claim_pending_starts(&pool, claim("owner-b", recovery_now, 1)).await?;
    assert_eq!(ids(&recovered), vec![id.clone()]);
    assert_eq!(recovered[0].claim_generation, 2);
    assert_eq!(pending_recovered.len(), 1);
    assert_eq!(pending_recovered[0].claim_generation, 2);
    let recovered_owner = recovered[0]
        .lease_owner
        .as_deref()
        .ok_or("recovered token missing")?;
    let pending_recovered_owner = pending_recovered[0]
        .lease_owner
        .as_deref()
        .ok_or("recovered pending token missing")?;
    assert!(!renew_deferred_decision(
        &pool,
        identity(&id, &owner),
        recovery_now + LEASE,
        recovery_now,
    )
    .await?);
    assert!(!renew_pending_start(
        &pool,
        pending_identity(&uuid(2), &pending_owner),
        recovery_now + LEASE,
        recovery_now,
    )
    .await?);
    assert!(renew_deferred_decision(
        &pool,
        identity(&id, recovered_owner),
        recovery_now + LEASE,
        recovery_now,
    )
    .await?);
    assert!(renew_pending_start(
        &pool,
        pending_identity(&uuid(2), pending_recovered_owner),
        recovery_now + LEASE,
        recovery_now,
    )
    .await?);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn lagging_clock_owner_cannot_renew_after_database_deadline() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("clock-skew-expiry").await?;
    // The owner's clock is five seconds behind; the database says both leases expired
    // one second ago. An owner-supplied now_ms that predates the database expiry must
    // not resurrect the lease.
    let claimed_at = wall_clock_ms() - 5_000;
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: claimed_at - 1_000,
        },
    )
    .await?;
    seed_pending_start(&pool, 2, claimed_at - 1_000).await?;
    let deferred_id = uuid(1);
    let pending_id = uuid(2);

    let claimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", claimed_at, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&claimed), vec![deferred_id.clone()]);
    let deferred_owner = claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?
        .to_owned();

    let started = claim_pending_starts(&pool, claim("owner-a", claimed_at, 1)).await?;
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].id, pending_id);
    let pending_owner = started[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?
        .to_owned();

    for (table, row_id) in [
        ("factory_deferred_decisions", &deferred_id),
        ("factory_pending_starts", &pending_id),
    ] {
        sqlx::query(&format!(
            "UPDATE {table} SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1::uuid"
        ))
        .bind(row_id)
        .execute(&pool)
        .await?;
    }

    assert!(
        !renew_deferred_decision(
            &pool,
            identity(&deferred_id, &deferred_owner),
            claimed_at + 2 * LEASE,
            claimed_at
        )
        .await?
    );
    assert!(
        complete_deferred_decision(&pool, identity(&deferred_id, &deferred_owner), claimed_at)
            .await?
            .is_none()
    );
    assert!(
        !renew_pending_start(
            &pool,
            pending_identity(&pending_id, &pending_owner),
            claimed_at + 2 * LEASE,
            claimed_at
        )
        .await?
    );
    assert!(
        complete_pending_start(
            &pool,
            pending_identity(&pending_id, &pending_owner),
            claimed_at
        )
        .await?
        .is_none()
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn lagging_host_clock_never_stores_an_expired_lease_deadline() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("clock-skew-assign").await?;
    // The host clock is two minutes behind the database. Deadlines computed from
    // it are already expired on the database clock and must be lifted onto it.
    let host_now = wall_clock_ms() - 120_000;
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: host_now - 1_000,
        },
    )
    .await?;
    seed_pending_start(&pool, 2, host_now - 1_000).await?;

    let claimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", host_now, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&claimed), vec![uuid(1)]);
    let claimed_deadline = claimed[0]
        .lease_expires_at_ms
        .ok_or("claimed deadline missing")?;
    assert!(
        claimed_deadline > host_now + LEASE,
        "claim must lift a deadline already expired on the database clock"
    );
    assert!(
        claimed_deadline >= wall_clock_ms() + LEASE - 5_000,
        "a lagging host must receive a full lease window from the database clock"
    );

    let started = claim_pending_starts(&pool, claim("owner-a", host_now, 1)).await?;
    assert_eq!(started.len(), 1);
    let started_deadline = started[0]
        .lease_expires_at_ms
        .ok_or("started deadline missing")?;
    assert!(started_deadline > host_now + LEASE);
    assert!(started_deadline >= wall_clock_ms() + LEASE - 5_000);

    // Push the stored deadlines just past the database clock so the renewal fence
    // passes, then renew with a lagging now_ms and an expired renew deadline.
    for table in ["factory_deferred_decisions", "factory_pending_starts"] {
        sqlx::query(&format!(
            "UPDATE {table} SET lease_expires_at = clock_timestamp() + interval '60 seconds'"
        ))
        .execute(&pool)
        .await?;
    }
    let renew_now = wall_clock_ms() - 120_000;
    let renew_deadline = renew_now + LEASE;
    let deferred_owner = claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?
        .to_owned();
    assert!(
        renew_deferred_decision(
            &pool,
            identity(&uuid(1), &deferred_owner),
            renew_deadline,
            renew_now
        )
        .await?
    );
    let deferred_renewed: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch from lease_expires_at) * 1000)::bigint \
         FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    assert!(
        deferred_renewed > renew_deadline,
        "renew must lift a deadline already expired on the database clock"
    );
    assert!(deferred_renewed >= wall_clock_ms() + LEASE - 5_000);

    let pending_owner = started[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?
        .to_owned();
    assert!(
        renew_pending_start(
            &pool,
            pending_identity(&uuid(2), &pending_owner),
            renew_deadline,
            renew_now
        )
        .await?
    );
    let pending_renewed: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch from lease_expires_at) * 1000)::bigint \
         FROM factory_pending_starts WHERE id = $1::uuid",
    )
    .bind(uuid(2))
    .fetch_one(&pool)
    .await?;
    assert!(pending_renewed > renew_deadline);
    assert!(pending_renewed >= wall_clock_ms() + LEASE - 5_000);

    // A deadline in the future on the database clock is preserved unchanged.
    sqlx::query(
        "UPDATE factory_deferred_decisions \
         SET lease_expires_at = clock_timestamp() + interval '60 seconds' WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .execute(&pool)
    .await?;
    let future_deadline = wall_clock_ms() + LEASE;
    assert!(
        renew_deferred_decision(
            &pool,
            identity(&uuid(1), &deferred_owner),
            future_deadline,
            wall_clock_ms()
        )
        .await?
    );
    let deferred_future: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch from lease_expires_at) * 1000)::bigint \
         FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    assert!(
        (deferred_future - future_deadline).abs() <= 5_000,
        "a future host deadline must be stored unchanged"
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

async fn seed_pending_start(pool: &PgPool, n: u64, available_ms: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
            available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'binding-1', $4, 'hello', 'pending', 0,
                 to_timestamp($5::float8 / 1000::float8), to_timestamp($6::float8 / 1000::float8),
                 to_timestamp($6::float8 / 1000::float8))",
    )
    .bind(uuid(n))
    .bind(ORG)
    .bind(PROJECT)
    .bind(format!("kick-{n}"))
    .bind(available_ms as f64)
    .bind((T0 + n as i64) as f64)
    .execute(pool)
    .await?;
    Ok(())
}

fn cycle_lease(owner: &str, now_ms: i64) -> CycleLease<'_> {
    CycleLease {
        owner_id: owner,
        now_ms,
        lease_expires_at_ms: now_ms + LEASE,
    }
}

fn slotted(decisions: &[ClaimedDecision]) -> Vec<(Slot, String)> {
    decisions
        .iter()
        .map(|claimed| (claimed.slot, claimed.row.id.clone()))
        .collect()
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn cycle_claims_each_lane_in_contract_order() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("cycle-order").await?;
    seed_pending_start(&pool, 1, T0).await?;
    seed_decision(
        &pool,
        Seed {
            n: 2,
            decision: json!({"type": "sendMessage"}),
            causal_chain: json!([]),
            actor: Some(root_actor()),
            status: "pending",
            available_ms: T0,
        },
    )
    .await?;
    seed_decision(
        &pool,
        Seed {
            n: 3,
            decision: json!({"type": "invokeSkill"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: T0,
        },
    )
    .await?;
    seed_decision(
        &pool,
        Seed {
            n: 4,
            decision: json!({"type": "transition"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: T0,
        },
    )
    .await?;

    let claims = claim_cycle(&pool, cycle_lease("owner-a", T0), SlotsInUse::default()).await?;

    for row in &claims.pending_starts {
        let token = row
            .lease_owner
            .as_deref()
            .ok_or("cycle pending claim token missing")?;
        assert_eq!(
            claim_generation(token).map(|generation| generation.get()),
            Some(row.claim_generation)
        );
    }
    for claimed in &claims.decisions {
        let token = claimed
            .row
            .lease_owner
            .as_deref()
            .ok_or("cycle decision claim token missing")?;
        assert_eq!(
            claim_generation(token).map(|generation| generation.get()),
            Some(claimed.row.claim_generation)
        );
    }
    let starts: Vec<String> = claims
        .pending_starts
        .iter()
        .map(|row| row.id.clone())
        .collect();
    assert_eq!(starts, vec![uuid(1)]);
    assert_eq!(
        slotted(&claims.decisions),
        vec![
            (Slot::Interactive, uuid(2)),
            (Slot::Run, uuid(3)),
            (Slot::Bookkeeping, uuid(4)),
        ]
    );
    assert_eq!(
        claims.slots,
        SlotsInUse {
            run: 2,
            interactive: 1,
            bookkeeping: 1,
        }
    );
    assert!(claims.busy);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn supported_claims_are_scoped_and_exclude_other_workers() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("supported-scope").await?;
    for (n, decision) in [
        (1, json!({"type": "invokeSkill"})),
        (2, json!({"type": "invokeSkill"})),
        (3, json!({"type": "sendMessage"})),
        (4, json!({"type": "sendMessage"})),
        (5, json!({"type": "signalActivity"})),
        (6, json!({"type": "sendMessage"})),
        (7, json!({"type": "invokeSkill"})),
    ] {
        seed_decision(
            &pool,
            Seed {
                n,
                decision,
                causal_chain: json!([]),
                actor: None,
                status: if n == 7 { "retry" } else { "pending" },
                available_ms: T0,
            },
        )
        .await?;
    }
    sqlx::query("UPDATE factory_deferred_decisions SET work_item_id = 'item' WHERE id IN ($1::uuid, $2::uuid, $3::uuid, $4::uuid, $5::uuid)")
        .bind(uuid(1)).bind(uuid(3)).bind(uuid(4)).bind(uuid(6)).bind(uuid(7)).execute(&pool).await?;
    sqlx::query("UPDATE factory_deferred_decisions SET approved_at = to_timestamp($2::float8 / 1000::float8) WHERE id = $1::uuid")
        .bind(uuid(6)).bind(T0 as f64).execute(&pool).await?;
    sqlx::query("UPDATE factory_deferred_decisions SET idempotency_key = 'factory-stage:test' WHERE id = $1::uuid")
        .bind(uuid(3)).execute(&pool).await?;
    sqlx::query("UPDATE factory_deferred_decisions SET idempotency_key = 'intake-route-again:test' WHERE id = $1::uuid")
        .bind(uuid(4)).execute(&pool).await?;
    sqlx::query("UPDATE factory_deferred_decisions SET org_id = 'other-org' WHERE id = $1::uuid")
        .bind(uuid(5))
        .execute(&pool)
        .await?;
    let rows = claim_supported_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 10),
            lane: None,
        },
        ORG,
    )
    .await?;
    assert_eq!(ids(&rows), vec![uuid(1), uuid(6), uuid(7)]);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn gitlab_authoring_claim_is_isolated_and_reclaims_retry() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("gitlab-authoring-claim").await?;
    let trusted_gitlab = json!({"type":"gitlab","trusted":true,"factoryAuthored":false});
    let authoring = |id: &str| {
        json!({
            "type":"sendMessage",
            "idempotencyKey":id,
            "priority":"high"
        })
    };
    let assessment = |id: &str| json!({"type":"sendMessage","idempotencyKey":id});
    for n in 1..=13 {
        let (decision, actor, status) = match n {
            1 => (
                authoring("gitlab:99:abc:address-merge-request-comment"),
                Some(trusted_gitlab.clone()),
                "retry",
            ),
            2 => (
                authoring("gitlab:99:abc:address-merge-request-comment"),
                Some(json!({"type":"github","trusted":true,"factoryAuthored":false})),
                "pending",
            ),
            3 => (
                authoring("gitlab:99:abc:address-merge-request-comment"),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            4 => (
                json!({"type":"sendMessage","idempotencyKey":"gitlab:99:abc:address-merge-request-comment","priority":"high","untrustedPullRequestEvent":true}),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            5 => (
                json!({"type":"sendMessage","idempotencyKey":"gitlab:99:abc:address-merge-request-comment","priority":"high","prepareBinding":true}),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            6 => (
                json!({"type":"sendMessage","idempotencyKey":"gitlab:99:abc:address-merge-request-comment","priority":"low"}),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            7 => (
                authoring("gitlab:99:different:address-merge-request-comment"),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            8 => (
                authoring("gitlab:99:abc:address-merge-request-comment"),
                Some(json!({"type":"gitlab","trusted":true,"factoryAuthored":true})),
                "pending",
            ),
            9 => (
                assessment("gitlab:99:abc:assess-work-completion"),
                Some(trusted_gitlab.clone()),
                "retry",
            ),
            10 => (
                json!({"type":"sendMessage","idempotencyKey":"gitlab:99:abc:assess-work-completion","priority":"low"}),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            11 => (
                assessment("gitlab:99:abc:assess-work-completion"),
                Some(json!({"type":"gitlab","trusted":false,"factoryAuthored":false})),
                "pending",
            ),
            12 => (
                json!({"type":"sendMessage","idempotencyKey":"gitlab:99:abc:assess-work-completion","prepareBinding":true}),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
            _ => (
                assessment("gitlab:99:abc:assess-work-completion"),
                Some(trusted_gitlab.clone()),
                "pending",
            ),
        };
        seed_decision(
            &pool,
            Seed {
                n,
                decision,
                causal_chain: json!([]),
                actor,
                status,
                available_ms: T0,
            },
        )
        .await?;
        sqlx::query("UPDATE factory_deferred_decisions SET work_item_id=CASE WHEN $2 IN (3,13) THEN NULL ELSE 'item' END, idempotency_key=CASE WHEN $2 >= 9 THEN 'gitlab:99:abc:assess-work-completion' ELSE 'gitlab:99:abc:address-merge-request-comment' END WHERE id=$1::uuid")
            .bind(uuid(n)).bind(n as i32).execute(&pool).await?;
    }
    sqlx::query("UPDATE factory_deferred_decisions SET attempts=2, last_error='temporary controller loss', failure_code='session_unavailable' WHERE id=$1::uuid")
        .bind(uuid(1)).execute(&pool).await?;
    let rows = claim_gitlab_authoring(&pool, claim("gitlab-owner", T0, 10), ORG).await?;
    assert_eq!(ids(&rows), vec![uuid(1), uuid(9)]);
    assert_eq!(rows[0].status, "leased");
    assert_eq!(rows[0].attempts, 3);
    assert!(
        rows[0]
            .lease_owner
            .as_deref()
            .is_some_and(|owner| owner.starts_with("gitlab-owner:"))
    );
    assert_eq!(rows[0].last_error, None);
    assert_eq!(rows[0].failure_code, None);
    let unclaimed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions WHERE id <> $1::uuid AND status='pending'",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    assert_eq!(unclaimed, 11);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn interactive_reserve_is_taken_before_run_slots() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("cycle-reserve").await?;
    for n in 1..=3 {
        seed_decision(
            &pool,
            Seed {
                n,
                decision: json!({"type": "sendMessage"}),
                causal_chain: json!([]),
                actor: Some(root_actor()),
                status: "pending",
                available_ms: T0,
            },
        )
        .await?;
    }

    let claims = claim_cycle(&pool, cycle_lease("owner-a", T0), SlotsInUse::default()).await?;

    assert_eq!(
        slotted(&claims.decisions),
        vec![
            (Slot::Interactive, uuid(1)),
            (Slot::Interactive, uuid(2)),
            (Slot::Run, uuid(3)),
        ]
    );
    assert_eq!(
        claims.slots,
        SlotsInUse {
            run: 1,
            interactive: 2,
            bookkeeping: 0,
        }
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn run_capacity_holds_across_cycles_without_double_claims() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("cycle-capacity").await?;
    for n in 1..=12 {
        seed_decision(
            &pool,
            Seed {
                n,
                decision: json!({"type": "invokeSkill"}),
                causal_chain: json!(["x"]),
                actor: None,
                status: "pending",
                available_ms: T0,
            },
        )
        .await?;
    }

    let first = claim_cycle(&pool, cycle_lease("owner-a", T0), SlotsInUse::default()).await?;
    assert_eq!(first.decisions.len(), 10);
    assert!(
        first
            .decisions
            .iter()
            .all(|claimed| claimed.slot == Slot::Run)
    );
    assert_eq!(
        first.slots,
        SlotsInUse {
            run: 10,
            interactive: 0,
            bookkeeping: 0
        }
    );

    let full = claim_cycle(&pool, cycle_lease("owner-b", T0), first.slots).await?;
    assert!(full.decisions.is_empty());
    assert_eq!(full.slots, first.slots);

    let rest = claim_cycle(&pool, cycle_lease("owner-c", T0), SlotsInUse::default()).await?;
    let mut rest_ids: Vec<String> = rest.decisions.iter().map(|c| c.row.id.clone()).collect();
    rest_ids.sort();
    assert_eq!(rest_ids, vec![uuid(11), uuid(12)]);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn cycle_delay_polls_when_busy_and_waits_for_next_due_when_idle() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("cycle-delay").await?;
    assert_eq!(cycle_delay_ms(&pool, T0, true, None).await?, POLL_MS);
    assert_eq!(
        cycle_delay_ms(&pool, T0, false, None).await?,
        IDLE_RECHECK_MS
    );
    assert_eq!(
        cycle_delay_ms(&pool, T0 + 5_000, false, Some(T0 + 30_000)).await?,
        25_000
    );

    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"type": "transition"}),
            causal_chain: json!(["x"]),
            actor: None,
            status: "pending",
            available_ms: T0 + 5_000,
        },
    )
    .await?;
    assert_eq!(
        cycle_delay_ms(&pool, T0, false, Some(T0 + 30_000)).await?,
        5_000
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}

fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn with_lease_keeps_a_claimed_decision_leased_while_it_runs() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("with-lease-renews").await?;
    let now = wall_clock_ms();
    seed_decision(
        &pool,
        Seed {
            n: 1,
            decision: json!({"kind": "start"}),
            causal_chain: json!([]),
            actor: Some(root_actor()),
            status: "pending",
            available_ms: now - 1_000,
        },
    )
    .await?;
    let claimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", now, 1),
            lane: None,
        },
    )
    .await?;
    let id = uuid(1);
    assert_eq!(ids(&claimed), vec![id.clone()]);
    let owner = claimed[0]
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;

    let renewed = std::sync::atomic::AtomicU32::new(0);
    let renew = |expires: i64| {
        let pool = pool.clone();
        let id = id.clone();
        let renewed = &renewed;
        async move {
            let ok = renew_deferred_decision(&pool, identity(&id, owner), expires, wall_clock_ms())
                .await
                .map_err(|e| e.to_string())?;
            renewed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok::<bool, String>(ok)
        }
    };
    scarlett_runtime::pg::factory_dispatch_lease_renewal::with_lease(60, renew, async {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(renewed.load(std::sync::atomic::Ordering::SeqCst) >= 2);

    let done = complete_deferred_decision(&pool, identity(&id, owner), wall_clock_ms())
        .await?
        .is_some();
    assert!(done, "owner must still hold the lease after renewals");
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn pending_store_fail_rejects_a_lost_lease_instead_of_reporting_success() -> TestResult {
    use scarlett_runtime::dispatcher::pending_store::PgPendingStartStore;
    use scarlett_runtime::run_start::StartError;
    use scarlett_runtime::run_start::pending_start::{
        PendingFailure, PendingStart, PendingStartStore,
    };

    let (pool, schema) = factory_schema::fresh_factory_pool("pending-store-fail").await?;
    let now = wall_clock_ms();
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
            available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'binding-1', 'kick-store', 'hello', 'pending', 0,
                 to_timestamp($4::float8 / 1000.0), to_timestamp($4::float8 / 1000.0),
                 to_timestamp($4::float8 / 1000.0))",
    )
    .bind(uuid(1))
    .bind(ORG)
    .bind(PROJECT)
    .bind(now as f64)
    .execute(&pool)
    .await?;
    let first = claim_pending_starts(&pool, claim("owner-a", now, 1)).await?;
    let stale_token = first[0]
        .lease_owner
        .clone()
        .ok_or("claim token missing")?;
    let mut record = PendingStart {
        id: uuid(1),
        org_id: ORG.into(),
        factory_project_id: PROJECT.into(),
        binding_id: "binding-1".into(),
        message: Some("hello".into()),
        kickoff_key: "kick-store".into(),
        attempts: i64::from(first[0].attempts),
    };
    sqlx::query(
        "UPDATE factory_pending_starts
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .execute(&pool)
    .await?;
    let reclaimed = claim_pending_starts(&pool, claim("owner-b", wall_clock_ms(), 1)).await?;
    assert_eq!(reclaimed.len(), 1);
    let live_token = reclaimed[0]
        .lease_owner
        .clone()
        .ok_or("reclaimed claim token missing")?;
    record.attempts = i64::from(reclaimed[0].attempts);
    let failure = |terminal| PendingFailure {
        available_at_ms: now + 20_000,
        last_error: "boom".into(),
        failure_code: scarlett_core::contracts::factory_dispatch_errors::FailureCode::Unknown,
        terminal,
    };
    let status = || async {
        sqlx::query_scalar::<_, String>("SELECT status FROM factory_pending_starts")
            .fetch_one(&pool)
            .await
    };

    // Reclaiming the expired lease fences its former owner without changing the row.
    let mut stale = PgPendingStartStore {
        pool: pool.clone(),
        owner_id: stale_token,
    };
    assert!(matches!(
        stale.fail(&record, failure(false)).await,
        Err(StartError::Unknown(_))
    ));
    assert_eq!(status().await?, "leased");

    // The current owner settles once.
    let mut store = PgPendingStartStore {
        pool: pool.clone(),
        owner_id: live_token,
    };
    assert_eq!(store.fail(&record, failure(false)).await, Ok(()));
    assert_eq!(status().await?, "retry");

    // The lease is gone after settlement; a repeat must not claim success
    // and must leave the settled row unchanged.
    assert!(matches!(
        store.fail(&record, failure(true)).await,
        Err(StartError::Unknown(_))
    ));
    assert_eq!(status().await?, "retry");
    assert!(
        !store
            .settle_failure(&record, &StartError::Stopped, now)
            .await
            .map_err(|error| format!("{error:?}"))?
    );
    factory_schema::drop_factory_schema(pool, &schema).await
}
