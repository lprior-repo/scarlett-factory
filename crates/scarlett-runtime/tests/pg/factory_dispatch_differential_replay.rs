use std::{error::Error, sync::Arc};

use scarlett_core::contracts::{
    factory_dispatch_cycle::{Cycle, Stage},
    factory_dispatch_policy::{
        DecisionLane, DecisionProvenance, DispatchLimits, SlotsInUse, decision_lane,
        next_cycle_delay_ms,
    },
};
use scarlett_runtime::pg::factory_dispatch_cycle::{CycleLease, claim_cycle_with_limits};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Barrier;

#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod factory_schema;

const FIXTURE: &str = include_str!("fixtures/dispatch_cycle_replay.json");
const T0: i64 = 1_800_000_000_000;
const ORG: &str = "org-1";
const PROJECT: &str = "proj-1";

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(FIXTURE)?)
}

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

async fn seed_automated_decision(pool: &PgPool, id: &str, available_at_ms: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (
            id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
            causal_chain, decision, status, attempts, available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'eval-1', 'work-1', 'decision-1', '[\"root\"]'::jsonb,
            '{\"type\":\"invokeSkill\",\"idempotencyKey\":\"decision-1\"}'::jsonb,
            'pending', 0, to_timestamp($4::float8 / 1000.0),
            to_timestamp($5::float8 / 1000.0), to_timestamp($5::float8 / 1000.0))",
    )
    .bind(id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(available_at_ms as f64)
    .bind(T0 as f64)
    .execute(pool)
    .await?;
    Ok(())
}

fn cycle_lease(owner: &str, now_ms: i64) -> CycleLease<'_> {
    CycleLease {
        owner_id: owner,
        now_ms,
        lease_expires_at_ms: now_ms + 30_000,
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn lost_wake_due_time_replay_matches_pure_core_and_pg_adapter() -> TestResult {
    let input = fixture()?;
    let replay = &input["lostWake"];
    let now_ms = T0 + replay["nowOffsetMs"].as_i64().ok_or("missing nowOffsetMs")?;
    let due_at_ms = T0 + replay["dueOffsetMs"].as_i64().ok_or("missing dueOffsetMs")?;
    let busy = replay["busy"].as_bool().ok_or("missing busy")?;
    let wake_delivered = replay["wakeDelivered"]
        .as_bool()
        .ok_or("missing wakeDelivered")?;
    assert!(!wake_delivered, "this replay models the lost notification");
    let expected_delay = replay["expectedDelayMs"]
        .as_i64()
        .ok_or("missing expectedDelayMs")?;

    let pure_cycle = Cycle::new(SlotsInUse::default());
    assert!(pure_cycle.request(Stage::Automated).is_some());
    let pure_delay = next_cycle_delay_ms(now_ms, busy, &[due_at_ms]);
    assert_eq!(pure_delay, expected_delay);

    let (pool, schema) = factory_schema::fresh_factory_pool("diff-lost-wake").await?;
    seed_automated_decision(&pool, &uuid(1), due_at_ms).await?;
    let due_from_adapter = scarlett_runtime::pg::factory_dispatch_leases::next_claimable_at_ms(&pool)
        .await?
        .ok_or("adapter did not report persisted due time")?;
    let adapter_delay = scarlett_runtime::pg::factory_dispatch_cycle::cycle_delay_ms(
        &pool, now_ms, busy, None,
    )
    .await?;
    assert_eq!(due_from_adapter, due_at_ms);
    assert_eq!(adapter_delay, pure_delay);

    let before_due = claim_cycle_with_limits(
        &pool,
        cycle_lease("owner-early", now_ms),
        SlotsInUse::default(),
        DispatchLimits::DEFAULT,
    )
    .await?;
    assert!(
        before_due.decisions.is_empty(),
        "lost wake must not invent an early claim"
    );
    assert!(!before_due.busy);
    let due_claim = claim_cycle_with_limits(
        &pool,
        cycle_lease("owner-due", due_at_ms),
        SlotsInUse::default(),
        DispatchLimits::DEFAULT,
    )
    .await?;
    assert_eq!(
        due_claim.decisions.iter().map(|item| item.row.id.clone()).collect::<Vec<_>>(),
        vec![uuid(1)]
    );
    assert_eq!(due_claim.slots.run, 1);
    factory_schema::drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn concurrent_claim_race_matches_pure_cycle_capacity() -> TestResult {
    let input = fixture()?;
    let replay = &input["claimRace"];
    let id = replay["decisionId"].as_str().ok_or("missing decisionId")?;
    let workers = usize::try_from(replay["workerCount"].as_u64().ok_or("missing workerCount")?)?;
    let expected_unique = usize::try_from(
        replay["expectedUniqueClaims"].as_u64().ok_or("missing expectedUniqueClaims")?,
    )?;
    let limits = DispatchLimits {
        max_in_flight: usize::try_from(
            replay["maxInFlight"].as_u64().ok_or("missing maxInFlight")?,
        )?,
        max_interactive_in_flight: usize::try_from(
            replay["maxInteractiveInFlight"]
                .as_u64()
                .ok_or("missing maxInteractiveInFlight")?,
        )?,
    };
    let decision_type = replay["decisionType"].as_str().ok_or("missing decisionType")?;
    let expected_lane = match replay["lane"].as_str() {
        Some("automated") => DecisionLane::Automated,
        Some("interactive") => DecisionLane::Interactive,
        Some("bookkeeping") => DecisionLane::Bookkeeping,
        _ => return Err("unknown replay lane".into()),
    };
    let lane = decision_lane(
        decision_type,
        None,
        &DecisionProvenance {
            github_actor: false,
            human: false,
            trusted: false,
            factory_authored: false,
            root_event: false,
        },
    );
    assert_eq!(lane, expected_lane);
    assert_eq!(lane, DecisionLane::Automated);

    let mut pure = Cycle::with_limits(SlotsInUse::default(), limits);
    let request = pure
        .request(Stage::Automated)
        .ok_or("pure core gave no automated capacity")?;
    let pure_claimed = pure.record_batch(request, 1);
    assert_eq!(pure_claimed.len(), expected_unique);
    assert_eq!(pure.slots().run, expected_unique);

    let (pool, schema) = factory_schema::fresh_factory_pool("diff-claim-race").await?;
    seed_automated_decision(&pool, id, T0).await?;
    let gate = Arc::new(Barrier::new(workers));
    let mut claims = Vec::with_capacity(workers);
    for index in 0..workers {
        let pool = pool.clone();
        let gate = gate.clone();
        let owner = format!("race-owner-{index}");
        let claim_limits = limits;
        claims.push(tokio::spawn(async move {
            gate.wait().await;
            claim_cycle_with_limits(
                &pool,
                cycle_lease(&owner, T0),
                SlotsInUse::default(),
                claim_limits,
            )
            .await
        }));
    }

    let mut claimed_ids = Vec::new();
    for claim in claims {
        let batch = claim.await??;
        for claimed in batch.decisions {
            assert_eq!(claimed.row.decision["type"].as_str(), Some(decision_type));
            claimed_ids.push(claimed.row.id);
        }
    }
    assert_eq!(claimed_ids.len(), expected_unique);
    assert_eq!(claimed_ids, vec![id.to_owned()]);
    let (status, attempts, generation): (String, i32, i64) = sqlx::query_as(
        "SELECT status, attempts, claim_generation \
         FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "leased");
    assert_eq!(attempts, 1);
    assert_eq!(generation, 1);
    factory_schema::drop_factory_schema(pool, &schema).await
}
