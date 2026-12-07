//! Lease and claim behavior of the Factory dispatcher against a real PostgreSQL server.
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! Each test creates its own schema, so tests can share one disposable database.

use mastra_contracts::factory_dispatch_policy::{
    DecisionLane, DecisionProvenance, POSTPONE_MS, decision_lane,
};
use mastra_contracts::factory_dispatch_errors::FailureCode;
use mastra_pg::factory_dispatch_leases::{
    DecisionClaim, DecisionFailure, DeferredDecisionRow, LeaseClaim, LeaseIdentity,
    PendingStartFailure, claim_deferred_decisions, claim_pending_starts,
    complete_deferred_decision, complete_pending_start, fail_deferred_decision,
    fail_pending_start, next_claimable_at_ms, postpone_deferred_decision,
    propose_deferred_decision, renew_deferred_decision, supersede_leased_decision,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const T0: i64 = 1_800_000_000_000;
const LEASE: i64 = 30_000;
const ORG: &str = "org-1";
const PROJECT: &str = "proj-1";

const DDL: &str = "
CREATE TABLE factory_deferred_decisions (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    evaluation_id text NOT NULL,
    work_item_id text,
    source_key text,
    idempotency_key text NOT NULL,
    causal_chain jsonb NOT NULL,
    actor jsonb,
    decision jsonb NOT NULL,
    status text NOT NULL,
    attempts integer NOT NULL,
    delivery_generation integer DEFAULT 0 NOT NULL,
    failure_occurrence integer DEFAULT 0 NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    last_error text,
    failure_code text,
    approved_at timestamp with time zone,
    approved_by text,
    completed_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE TABLE factory_pending_starts (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL,
    kickoff_key text NOT NULL,
    message text,
    status text NOT NULL,
    attempts integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
";

/// Connects to the test server in a fresh schema, or returns `None` with the skip reason.
async fn fresh_pool(label: &str) -> Result<Option<(PgPool, String)>, Box<dyn Error>> {
    let Ok(url) = std::env::var("SCARLETT_PG_TEST_URL") else {
        eprintln!("skipping {label}: SCARLETT_PG_TEST_URL is not set");
        return Ok(None);
    };
    let schema = format!("dispatch_{}", label.replace('-', "_"));
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(Some((pool, schema)))
}

async fn drop_schema(pool: PgPool, schema: &str) -> TestResult {
    pool.close().await;
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await?;
    admin.close().await;
    Ok(())
}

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

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn two_owners_never_claim_the_same_decision() -> TestResult {
    let Some((pool, schema)) = fresh_pool("two-owners").await? else {
        return Ok(());
    };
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
    assert_eq!(first[0].lease_owner.as_deref(), Some("owner-a"));
    assert_eq!(first[0].lease_expires_at_ms, Some(T0 + LEASE));
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn expired_lease_is_reclaimed_and_old_owner_is_fenced() -> TestResult {
    let Some((pool, schema)) = fresh_pool("expired-lease").await? else {
        return Ok(());
    };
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
    let first = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&first), vec![id.clone()]);

    let early = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", T0 + LEASE - 1, 1),
            lane: None,
        },
    )
    .await?;
    assert!(early.is_empty(), "a live lease must not be taken");

    let reclaimed = claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", T0 + LEASE, 1),
            lane: None,
        },
    )
    .await?;
    assert_eq!(ids(&reclaimed), vec![id.clone()]);
    assert_eq!(reclaimed[0].attempts, 2);
    assert_eq!(reclaimed[0].lease_owner.as_deref(), Some("owner-b"));

    let stale = identity(&id, "owner-a");
    assert!(!renew_deferred_decision(&pool, stale, T0 + 2 * LEASE, T0 + LEASE).await?);
    assert!(complete_deferred_decision(&pool, stale, T0 + LEASE).await?.is_none());
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn retryable_failure_waits_for_available_at_and_advances_generation() -> TestResult {
    let Some((pool, schema)) = fresh_pool("retry-wait").await? else {
        return Ok(());
    };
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
    claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 1),
            lane: None,
        },
    )
    .await?;

    let retry_at = T0 + 60_000;
    let failed = fail_deferred_decision(
        &pool,
        identity(&id, "owner-a"),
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
    assert_eq!(retried[0].last_error, None, "a fresh claim clears the last error");
    assert_eq!(retried[0].failure_code, None);

    let terminal = fail_deferred_decision(
        &pool,
        identity(&id, "owner-a"),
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
    assert_eq!(terminal.delivery_generation, 1, "completed work is not redelivered");
    assert_eq!(terminal.failure_occurrence, 1);
    assert_eq!(terminal.completed_at_ms, Some(retry_at + 1));
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn postpone_hands_back_without_counting_an_attempt() -> TestResult {
    let Some((pool, schema)) = fresh_pool("postpone").await? else {
        return Ok(());
    };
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
    claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 1),
            lane: None,
        },
    )
    .await?;
    let postponed = postpone_deferred_decision(
        &pool,
        identity(&id, "owner-a"),
        T0 + POSTPONE_MS,
        T0 + 5,
    )
    .await?
    .ok_or("owner-a must still hold the lease")?;
    assert_eq!(postponed.status, "pending");
    assert_eq!(postponed.attempts, 0);
    assert_eq!(postponed.lease_owner, None);
    assert_eq!(postponed.available_at_ms, T0 + POSTPONE_MS);
    assert_eq!(postponed.last_error, None);
    drop_schema(pool, &schema).await
}

struct LaneFixture {
    n: u64,
    decision_type: &'static str,
    idle: Option<&'static str>,
    actor: Option<Value>,
    causal: Value,
    expected: DecisionLane,
}

fn lane_fixtures() -> Vec<LaneFixture> {
    let root = || Some(root_actor());
    let with_actor = |field: &str, value: Value| {
        let mut actor = root_actor();
        if let Some(object) = actor.as_object_mut() {
            object.insert(field.to_owned(), value);
        }
        Some(actor)
    };
    vec![
        LaneFixture {
            n: 1,
            decision_type: "sendMessage",
            idle: None,
            actor: root(),
            causal: json!([]),
            expected: DecisionLane::Interactive,
        },
        LaneFixture {
            n: 2,
            decision_type: "signalActivity",
            idle: Some("wake"),
            actor: root(),
            causal: json!([]),
            expected: DecisionLane::Interactive,
        },
        LaneFixture {
            n: 3,
            decision_type: "sendMessage",
            idle: Some("persist"),
            actor: root(),
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 4,
            decision_type: "sendMessage",
            idle: None,
            actor: root(),
            causal: json!(["parent"]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 5,
            decision_type: "invokeSkill",
            idle: None,
            actor: root(),
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 6,
            decision_type: "sendMessage",
            idle: None,
            actor: with_actor("trusted", json!(false)),
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 7,
            decision_type: "sendMessage",
            idle: None,
            actor: with_actor("factoryAuthored", json!(true)),
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 8,
            decision_type: "sendMessage",
            idle: None,
            actor: with_actor("human", json!(false)),
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 9,
            decision_type: "sendMessage",
            idle: None,
            actor: Some(json!({"type": "system", "human": true, "trusted": true, "factoryAuthored": false})),
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 10,
            decision_type: "sendMessage",
            idle: None,
            actor: None,
            causal: json!([]),
            expected: DecisionLane::Automated,
        },
        LaneFixture {
            n: 11,
            decision_type: "moveCard",
            idle: None,
            actor: root(),
            causal: json!([]),
            expected: DecisionLane::Bookkeeping,
        },
    ]
}

fn provenance(fixture: &LaneFixture) -> DecisionProvenance {
    let field = |name: &str| fixture.actor.as_ref().and_then(|actor| actor.get(name));
    DecisionProvenance {
        github_actor: field("type") == Some(&json!("github")),
        human: field("human") == Some(&json!(true)),
        trusted: field("trusted") == Some(&json!(true)),
        factory_authored: field("factoryAuthored") != Some(&json!(false)),
        root_event: fixture.causal.as_array().is_some_and(Vec::is_empty),
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn lane_predicates_agree_with_contract_classification() -> TestResult {
    let Some((pool, schema)) = fresh_pool("lanes").await? else {
        return Ok(());
    };
    let fixtures = lane_fixtures();
    for fixture in &fixtures {
        let idle = fixture.idle;
        let contract = decision_lane(fixture.decision_type, idle, &provenance(fixture));
        assert_eq!(contract, fixture.expected, "contract lane for fixture {}", fixture.n);
        let mut decision = json!({"type": fixture.decision_type});
        if let (Some(object), Some(idle)) = (decision.as_object_mut(), idle) {
            object.insert("idleBehavior".to_owned(), json!(idle));
        }
        seed_decision(
            &pool,
            Seed {
                n: fixture.n,
                decision,
                causal_chain: fixture.causal.clone(),
                actor: fixture.actor.clone(),
                status: "pending",
                available_ms: T0,
            },
        )
        .await?;
    }

    for lane in [
        DecisionLane::Interactive,
        DecisionLane::Automated,
        DecisionLane::Bookkeeping,
    ] {
        let claimed = claim_deferred_decisions(
            &pool,
            DecisionClaim {
                lease: claim("owner-a", T0, 100),
                lane: Some(lane),
            },
        )
        .await?;
        let mut got = ids(&claimed);
        got.sort();
        let mut want: Vec<String> = fixtures
            .iter()
            .filter(|fixture| fixture.expected == lane)
            .map(|fixture| uuid(fixture.n))
            .collect();
        want.sort();
        assert_eq!(got, want, "SQL lane {lane:?} must match the contract");
        for row in &claimed {
            supersede_leased_decision(&pool, identity(&row.id, "owner-a"), T0 + 1)
                .await?
                .ok_or("owner-a holds each claimed row")?;
        }
    }
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn wrong_owner_cannot_renew_or_settle_and_completion_is_recorded() -> TestResult {
    let Some((pool, schema)) = fresh_pool("fencing").await? else {
        return Ok(());
    };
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
    claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 1),
            lane: None,
        },
    )
    .await?;

    assert!(!renew_deferred_decision(&pool, identity(&id, "owner-b"), T0 + LEASE, T0).await?);
    assert!(complete_deferred_decision(&pool, identity(&id, "owner-b"), T0).await?.is_none());
    assert!(renew_deferred_decision(&pool, identity(&id, "owner-a"), T0 + 2 * LEASE, T0 + 1).await?);

    let done = complete_deferred_decision(&pool, identity(&id, "owner-a"), T0 + 2)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(done.status, "succeeded");
    assert_eq!(done.lease_owner, None);
    assert_eq!(done.completed_at_ms, Some(T0 + 2));
    assert!(claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0 + 10 * LEASE, 5),
            lane: None,
        },
    )
    .await?
    .is_empty());
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn proposed_decision_waits_for_approval_and_is_never_claimed() -> TestResult {
    let Some((pool, schema)) = fresh_pool("propose").await? else {
        return Ok(());
    };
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
    claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-a", T0, 1),
            lane: None,
        },
    )
    .await?;
    let proposed = propose_deferred_decision(&pool, identity(&id, "owner-a"), T0 + 1)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(proposed.status, "proposed");
    assert_eq!(proposed.attempts, 0);
    assert!(claim_deferred_decisions(
        &pool,
        DecisionClaim {
            lease: claim("owner-b", T0 + 10 * LEASE, 5),
            lane: None,
        },
    )
    .await?
    .is_empty());
    assert_eq!(next_claimable_at_ms(&pool).await?, None);
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn pending_start_claims_retry_and_complete() -> TestResult {
    let Some((pool, schema)) = fresh_pool("pending-start").await? else {
        return Ok(());
    };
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

    let retry_at = T0 + 20_000;
    let failed = fail_pending_start(
        &pool,
        identity(&id, "owner-a"),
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
    assert!(claim_pending_starts(&pool, claim("owner-a", retry_at - 1, 3))
        .await?
        .is_empty());

    let again = claim_pending_starts(&pool, claim("owner-a", retry_at, 3)).await?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].attempts, 2);
    let sent = complete_pending_start(&pool, identity(&id, "owner-a"), retry_at + 1)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(sent.status, "sent");
    assert!(claim_pending_starts(&pool, claim("owner-a", retry_at + LEASE, 3))
        .await?
        .is_empty());
    drop_schema(pool, &schema).await
}
