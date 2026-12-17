use mastra_contracts::factory_dispatch_cycle::Slot;
use mastra_contracts::factory_dispatch_errors::FailureCode;
use mastra_contracts::factory_dispatch_policy::{
    DecisionLane, DecisionProvenance, POSTPONE_MS, decision_lane,
};
use mastra_contracts::factory_dispatch_policy::{IDLE_RECHECK_MS, POLL_MS, SlotsInUse};
use mastra_pg::factory_dispatch_cycle::{ClaimedDecision, CycleLease, claim_cycle, cycle_delay_ms};
use mastra_pg::factory_dispatch_leases::{
    DecisionClaim, DecisionFailure, DeferredDecisionRow, LeaseClaim, LeaseIdentity,
    PendingClaimUpdate, PendingStartFailure, begin_claim_transaction, claim_deferred_decisions,
    claim_gitlab_authoring, claim_pending_starts, claim_supported_decisions,
    complete_deferred_decision, complete_pending_start, defer_pending_start,
    fail_deferred_decision, fail_pending_start, next_claimable_at_ms, postpone_deferred_decision,
    propose_deferred_decision, renew_deferred_decision, supersede_leased_decision,
    update_pending_claim,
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
    assert!(
        complete_deferred_decision(&pool, stale, T0 + LEASE)
            .await?
            .is_none()
    );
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
    assert_eq!(
        retried[0].last_error, None,
        "a fresh claim clears the last error"
    );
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
    assert_eq!(
        terminal.delivery_generation, 1,
        "completed work is not redelivered"
    );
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
    let postponed =
        postpone_deferred_decision(&pool, identity(&id, "owner-a"), T0 + POSTPONE_MS, T0 + 5)
            .await?
            .ok_or("owner-a must still hold the lease")?;
    assert_eq!(postponed.status, "pending");
    assert_eq!(postponed.attempts, 0);
    assert_eq!(postponed.lease_owner, None);
    assert_eq!(postponed.available_at_ms, T0 + POSTPONE_MS);
    assert_eq!(postponed.last_error, None);
    drop_schema(pool, &schema).await
}

fn captured_lane_cases() -> Result<Vec<Value>, Box<dyn Error>> {
    let capture: Value = serde_json::from_str(include_str!(
        "../../mastra-contracts/parity/dispatch_lanes.json"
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
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn lane_predicates_agree_with_captured_original_lanes() -> TestResult {
    let Some((pool, schema)) = fresh_pool("lanes").await? else {
        return Ok(());
    };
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
    assert!(
        complete_deferred_decision(&pool, identity(&id, "owner-b"), T0)
            .await?
            .is_none()
    );
    assert!(
        renew_deferred_decision(&pool, identity(&id, "owner-a"), T0 + 2 * LEASE, T0 + 1).await?
    );

    let done = complete_deferred_decision(&pool, identity(&id, "owner-a"), T0 + 2)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(done.status, "succeeded");
    assert_eq!(done.lease_owner, None);
    assert_eq!(done.completed_at_ms, Some(T0 + 2));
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
    assert!(
        claim_pending_starts(&pool, claim("owner-a", retry_at - 1, 3))
            .await?
            .is_empty()
    );

    let again = claim_pending_starts(&pool, claim("owner-a", retry_at, 3)).await?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].attempts, 2);
    let sent = complete_pending_start(&pool, identity(&id, "owner-a"), retry_at + 1)
        .await?
        .ok_or("owner-a holds the lease")?;
    assert_eq!(sent.status, "sent");
    assert!(
        claim_pending_starts(&pool, claim("owner-a", retry_at + LEASE, 3))
            .await?
            .is_empty()
    );
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn pending_start_defer_releases_lease_without_consuming_attempt() -> TestResult {
    let Some((pool, schema)) = fresh_pool("pending-start-defer").await? else {
        return Ok(());
    };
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
    let defer_until = T0 + 5_000;
    let (wrong_owner, owner) = tokio::join!(
        defer_pending_start(&pool, identity(&id, "owner-b"), defer_until, T0 + 1),
        defer_pending_start(&pool, identity(&id, "owner-a"), defer_until, T0 + 1),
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
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn expired_pending_start_reclaim_fences_late_owner_and_settles_once() -> TestResult {
    let (pool, schema) = fresh_pool("pending-start-reclaim")
        .await?
        .ok_or(std::io::Error::other("SCARLETT_PG_TEST_URL is required"))?;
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
    assert_eq!(owner_a[0].status, "leased");
    assert_eq!(owner_a[0].attempts, 1);
    assert_eq!(owner_a[0].binding_id, "binding-1");
    assert_eq!(owner_a[0].lease_owner.as_deref(), Some("owner-a"));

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
    assert_eq!(owner_b[0].lease_owner.as_deref(), Some("owner-b"));

    let owner_a_identity = identity(&id, "owner-a");
    assert!(complete_pending_start(&pool, owner_a_identity, wall_clock_ms()).await?.is_none());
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
    assert!(!update_pending_claim(
        &mut tx,
        owner_a_identity,
        "binding-1",
        1,
        PendingClaimUpdate::Complete,
    )
    .await?);
    assert!(!update_pending_claim(
        &mut tx,
        identity(&id, "owner-b"),
        "other-binding",
        2,
        PendingClaimUpdate::Complete,
    )
    .await?);
    assert!(!update_pending_claim(
        &mut tx,
        identity(&id, "owner-b"),
        "binding-1",
        1,
        PendingClaimUpdate::Complete,
    )
    .await?);
    assert!(!update_pending_claim(
        &mut tx,
        LeaseIdentity {
            org_id: "other-org",
            ..identity(&id, "owner-b")
        },
        "binding-1",
        2,
        PendingClaimUpdate::Complete,
    )
    .await?);
    assert!(!update_pending_claim(
        &mut tx,
        LeaseIdentity {
            factory_project_id: "other-project",
            ..identity(&id, "owner-b")
        },
        "binding-1",
        2,
        PendingClaimUpdate::Complete,
    )
    .await?);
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
            Some("owner-b".to_owned()),
            ORG.to_owned(),
            PROJECT.to_owned(),
            "binding-1".to_owned(),
        )
    );

    let mut tx = begin_claim_transaction(&pool).await?;
    assert!(update_pending_claim(
        &mut tx,
        identity(&id, "owner-b"),
        "binding-1",
        2,
        PendingClaimUpdate::Complete,
    )
    .await?);
    assert!(!update_pending_claim(
        &mut tx,
        identity(&id, "owner-b"),
        "binding-1",
        2,
        PendingClaimUpdate::Complete,
    )
    .await?);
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
    assert!(complete_pending_start(&pool, identity(&id, "owner-b"), wall_clock_ms()).await?.is_none());
    drop_schema(pool, &schema).await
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
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn cycle_claims_each_lane_in_contract_order() -> TestResult {
    let Some((pool, schema)) = fresh_pool("cycle-order").await? else {
        return Ok(());
    };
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
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn supported_claims_are_scoped_and_exclude_other_workers() -> TestResult {
    let Some((pool, schema)) = fresh_pool("supported-scope").await? else {
        return Ok(());
    };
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
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn gitlab_authoring_claim_is_isolated_and_reclaims_retry() -> TestResult {
    let Some((pool, schema)) = fresh_pool("gitlab-authoring-claim").await? else {
        return Ok(());
    };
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
    assert_eq!(rows[0].lease_owner.as_deref(), Some("gitlab-owner"));
    assert_eq!(rows[0].last_error, None);
    assert_eq!(rows[0].failure_code, None);
    let unclaimed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions WHERE id <> $1::uuid AND status='pending'",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    assert_eq!(unclaimed, 11);
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn interactive_reserve_is_taken_before_run_slots() -> TestResult {
    let Some((pool, schema)) = fresh_pool("cycle-reserve").await? else {
        return Ok(());
    };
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
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn run_capacity_holds_across_cycles_without_double_claims() -> TestResult {
    let Some((pool, schema)) = fresh_pool("cycle-capacity").await? else {
        return Ok(());
    };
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
    drop_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn cycle_delay_polls_when_busy_and_waits_for_next_due_when_idle() -> TestResult {
    let Some((pool, schema)) = fresh_pool("cycle-delay").await? else {
        return Ok(());
    };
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
    assert_eq!(cycle_delay_ms(&pool, T0, false, None).await?, 5_000);
    drop_schema(pool, &schema).await
}

fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn with_lease_keeps_a_claimed_decision_leased_while_it_runs() -> TestResult {
    let Some((pool, schema)) = fresh_pool("with-lease-renews").await? else {
        return Ok(());
    };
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

    let renewed = std::sync::atomic::AtomicU32::new(0);
    let renew = |expires: i64| {
        let pool = pool.clone();
        let id = id.clone();
        let renewed = &renewed;
        async move {
            let ok =
                renew_deferred_decision(&pool, identity(&id, "owner-a"), expires, wall_clock_ms())
                    .await
                    .map_err(|e| e.to_string())?;
            renewed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok::<bool, String>(ok)
        }
    };
    mastra_pg::factory_dispatch_lease_renewal::with_lease(60, renew, async {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(renewed.load(std::sync::atomic::Ordering::SeqCst) >= 2);

    let done = complete_deferred_decision(&pool, identity(&id, "owner-a"), wall_clock_ms())
        .await?
        .is_some();
    assert!(done, "owner must still hold the lease after renewals");
    drop_schema(pool, &schema).await
}
