//! Disposable PostgreSQL trial of the dispatch committed-claim/restart boundary.
//!
//! The first committed claim's response is deliberately discarded and its wake
//! is not published. A fresh dispatcher must wait for the persisted lease due
//! time, then recover and settle locally; a second row exercises terminal
//! accounting. No provider, model, or other external service is contacted.
//!
//! Run only with `SCARLETT_DISPATCH_RECOVERY_TRIAL_DISPOSABLE_DB=yes` and
//! `SCARLETT_DISPATCH_RECOVERY_TRIAL_DATABASE_URL` pointing to disposable
//! PostgreSQL with permission to create and drop scratch databases.

use std::{
    error::Error,
    future::Future,
    io,
    time::{Duration, Instant},
};

use scarlett_core::contracts::{
    factory_dispatch_policy::POLL_MS, factory_dispatch_settle::AttemptError,
};
use scarlett_runtime::{
    dispatcher::{
        Dispatcher, LEASE_MS,
        effects::{Outcome, Settled, SystemClock, dispatch_decision},
    },
    pg::{
        factory_dispatch_leases::DeferredDecisionRow,
        factory_dispatch_settle::{Admission, DecisionEffects, DispatchAttempt, PgDecisionStore},
    },
};
use serde_json::{Value, json};
use sqlx::{
    Connection, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use uuid::Uuid;

#[path = "support/trial_safety.rs"]
mod trial_safety;

const DDL: &str = "
CREATE TABLE factory_deferred_decisions (
    id uuid NOT NULL PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
    evaluation_id text NOT NULL, work_item_id text, source_key text,
    idempotency_key text NOT NULL, causal_chain jsonb NOT NULL, actor jsonb,
    decision jsonb NOT NULL, status text NOT NULL, attempts integer NOT NULL,
    claim_generation bigint NOT NULL DEFAULT 0, delivery_generation integer NOT NULL DEFAULT 0,
    failure_occurrence integer NOT NULL DEFAULT 0, available_at timestamptz NOT NULL,
    lease_owner text, lease_expires_at timestamptz, last_error text, failure_code text,
    approved_at timestamptz, approved_by text, completed_at timestamptz,
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
);
CREATE TABLE factory_pending_starts (
    id uuid NOT NULL PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
    binding_id text NOT NULL, kickoff_key text NOT NULL, message text, status text NOT NULL,
    attempts integer NOT NULL, claim_generation bigint NOT NULL DEFAULT 0,
    available_at timestamptz NOT NULL, lease_owner text, lease_expires_at timestamptz,
    failure_code text, last_error text,
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
);
CREATE TABLE factory_run_bindings (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
    work_item_id text NOT NULL
);
CREATE TABLE factory_board_items (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, metadata jsonb
);";

type TrialResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[tokio::main]
async fn main() -> TrialResult<()> {
    let options = disposable_options()?;
    let mut admin = PgConnection::connect_with(&options.clone().database("postgres")).await?;
    let database = format!(
        "dispatch_recovery_{}_{}",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&mut admin)
        .await?;

    let trial_options = options.database(&database);
    let trial = match tokio::spawn(async move { run_in_database(trial_options).await }).await {
        Ok(outcome) => outcome,
        Err(error) => {
            Err(io::Error::other(format!("trial task panicked or was cancelled: {error}")).into())
        }
    };
    let cleanup = sqlx::query(&format!(
        "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
    ))
    .execute(&mut admin)
    .await
    .map(|_| ());
    match (trial, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
            "trial failed ({error}); database cleanup failed ({cleanup})"
        ))
        .into()),
    }
}

fn disposable_options() -> TrialResult<PgConnectOptions> {
    trial_safety::disposable_database_options(
        std::env::var("SCARLETT_DISPATCH_RECOVERY_TRIAL_DISPOSABLE_DB").ok(),
        std::env::var("SCARLETT_DISPATCH_RECOVERY_TRIAL_DATABASE_URL").ok(),
        "SCARLETT_DISPATCH_RECOVERY_TRIAL_DISPOSABLE_DB",
        "SCARLETT_DISPATCH_RECOVERY_TRIAL_DATABASE_URL",
    )
}

async fn run_in_database(options: PgConnectOptions) -> TrialResult<()> {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    let result = async {
        sqlx::raw_sql(DDL).execute(&pool).await?;
        run_trial(&pool).await
    }
    .await;
    pool.close().await;
    result
}

const ORG: &str = "trial-org";
const PROJECT: &str = "trial-project";

#[derive(Clone, Copy)]
struct LocalEffects {
    fail_execution: bool,
}

impl DecisionEffects for LocalEffects {
    fn admit(
        &self,
        _: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<Admission, AttemptError>> + Send {
        std::future::ready(Ok(Admission::Execute))
    }
    fn prepare(
        &self,
        _: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        std::future::ready(Ok(()))
    }
    fn execute(
        &self,
        _: &DeferredDecisionRow,
        _: i64,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        let result = if self.fail_execution {
            Err(AttemptError::plain("trial-only deterministic failure"))
        } else {
            Ok(())
        };
        std::future::ready(result)
    }
}

async fn run_trial(pool: &PgPool) -> TrialResult<()> {
    let id = row_id(1);
    seed(pool, 1, 0).await?;
    let mut lost_owner = Dispatcher::new("trial-before-restart", pool.clone());
    lost_owner.start();
    let committed = lost_owner.run_cycle(SystemClock::now_ms()).await?;
    let first = committed
        .decisions
        .iter()
        .find(|claim| claim.row.id == id)
        .ok_or("initial dispatcher did not claim the trial row")?;
    if first.row.attempts != 1 {
        return Err(io::Error::other("initial attempt accounting was not one").into());
    }
    let first_token = first
        .row
        .lease_owner
        .clone()
        .ok_or("initial committed lease token missing")?;
    let due_at = lease_deadline(&committed)?;
    drop(committed); // The database transaction committed; simulate losing its response.
    drop(lost_owner); // Process restart discards its in-memory ledger and held slot.

    let mut restarted = Dispatcher::new("trial-after-restart", pool.clone());
    restarted.start(); // No broker and no wake() call: recovery relies on polling only.
    let recovery_started = Instant::now();
    let restart_now = SystemClock::now_ms();
    let early = restarted.run_cycle(restart_now).await?;
    if !early.decisions.is_empty() || !early.pending_starts.is_empty() {
        return Err(io::Error::other(
            "restarted dispatcher reclaimed the unexpired committed claim",
        )
        .into());
    }
    drop(early);
    let due_delay_ms = restarted.next_delay_ms(restart_now, false, None).await?;
    let due_remaining_ms = due_at.saturating_sub(restart_now).max(0);
    let recovery_budget_ms = LEASE_MS.saturating_add(POLL_MS.saturating_mul(3));
    let (recovered, polls) = recover_after_restart(&mut restarted, &id, recovery_budget_ms).await?;
    let elapsed_ms = u64::try_from(recovery_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let claim = recovered
        .decisions
        .iter()
        .find(|claim| claim.row.id == id)
        .ok_or("restart recovery did not return the original row")?;
    if claim.row.attempts != 2 || claim.row.claim_generation != 2 {
        return Err(io::Error::other(
            "restart did not conservatively advance attempt and claim generation",
        )
        .into());
    }
    let row = claim.row.clone();
    let new_token = row
        .lease_owner
        .as_deref()
        .ok_or("recovered lease token missing")?;
    if new_token == first_token {
        return Err(io::Error::other("recovery reused the lost lease token").into());
    }
    let outcome = dispatch_decision(
        &PgDecisionStore { pool },
        &LocalEffects {
            fail_execution: false,
        },
        &row,
        DispatchAttempt {
            owner_id: new_token,
            cycle_now_ms: SystemClock::now_ms(),
            clock: &SystemClock,
            lease_ms: LEASE_MS,
        },
    )
    .await
    .map_err(|error| {
        io::Error::other(format!("recovered dispatch settlement failed: {error:?}"))
    })?;
    if outcome != Outcome::Completed {
        return Err(io::Error::other(format!("expected local success, got {outcome:?}")).into());
    }
    restarted.release(claim.slot);
    let (recovered_status, recovered_attempts): (String, i32) = sqlx::query_as(
        "SELECT status, attempts FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(pool)
    .await?;
    if recovered_status != "succeeded" || recovered_attempts != 2 {
        return Err(io::Error::other(
            "recovered decision did not persist successful terminal accounting",
        )
        .into());
    }

    let terminal = settle_terminal(pool).await?;
    println!(
        "{}",
        json!({
            "trial": "dispatch_recovery_trial",
            "wake": {"commit_wake_published": false, "restart_wake_observed": false, "recovery_source": "polling"},
            "lost_response": {"claim_committed": true, "attempt": 1, "claim_generation": 1},
            "recovery": {
                "lease_ms": LEASE_MS, "next_due_delay_ms": due_delay_ms,
                "lease_due_remaining_at_restart_ms": due_remaining_ms,
                "elapsed_until_recovered_ms": elapsed_ms, "polls_after_restart": polls,
                "early_reclaim_count": 0, "attempt": claim.row.attempts,
                "claim_generation": claim.row.claim_generation, "status": recovered_status
            },
            "terminal_accounting": terminal,
            "external_services_contacted": false
        })
    );
    Ok(())
}

async fn recover_after_restart(
    dispatcher: &mut Dispatcher,
    id: &str,
    budget_ms: i64,
) -> TrialResult<(
    scarlett_runtime::pg::factory_dispatch_cycle::CycleClaims,
    usize,
)> {
    let budget = Duration::from_millis(u64::try_from(budget_ms)?);
    let cadence = Duration::from_millis(u64::try_from(POLL_MS)?);
    let deadline = Instant::now() + budget;
    let mut polls = 0;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::other(
                "lost-wake recovery exceeded its bounded lease-and-poll budget",
            )
            .into());
        }
        let claims = dispatcher.run_cycle(SystemClock::now_ms()).await?;
        polls += 1;
        if claims.decisions.iter().any(|claim| claim.row.id == id) {
            return Ok((claims, polls));
        }
        drop(claims);
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(cadence.min(remaining)).await;
    }
}
fn row_id(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

async fn seed(pool: &PgPool, n: u64, attempts: i32) -> TrialResult<()> {
    let at = SystemClock::now_ms();
    sqlx::query("INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at) VALUES ($1::uuid,$2,$3,'trial-eval',$4,'[\"synthetic\"]','{\"type\":\"invokeSkill\"}','pending',$5,to_timestamp($6::float8/1000),to_timestamp($6::float8/1000),to_timestamp($6::float8/1000))")
        .bind(row_id(n)).bind(ORG).bind(PROJECT).bind(format!("dispatch-recovery-{n}")).bind(attempts).bind(at as f64).execute(pool).await?;
    Ok(())
}

fn lease_deadline(
    claims: &scarlett_runtime::pg::factory_dispatch_cycle::CycleClaims,
) -> TrialResult<i64> {
    claims
        .decisions
        .iter()
        .filter_map(|claim| claim.row.lease_expires_at_ms)
        .max()
        .ok_or_else(|| io::Error::other("committed claim did not carry an expiry").into())
}

async fn recover_after_expiry(
    dispatcher: &mut Dispatcher,
    due_at: i64,
) -> TrialResult<scarlett_runtime::pg::factory_dispatch_cycle::CycleClaims> {
    let deadline = Instant::now() + Duration::from_millis(LEASE_MS as u64 + POLL_MS as u64 * 2);
    loop {
        let now = SystemClock::now_ms();
        if Instant::now() >= deadline {
            return Err(io::Error::other(
                "lease expiry recovery exceeded its bounded polling window",
            )
            .into());
        }
        if now < due_at {
            let delay = dispatcher
                .next_delay_ms(now, false, None)
                .await?
                .min(due_at.saturating_sub(now))
                .max(1);
            tokio::time::sleep(Duration::from_millis(delay as u64)).await;
            continue;
        }
        let claims = dispatcher.run_cycle(now).await?;
        if claims
            .decisions
            .iter()
            .any(|claim| claim.row.id == row_id(1))
        {
            return Ok(claims);
        }
        tokio::time::sleep(Duration::from_millis(POLL_MS as u64)).await;
    }
}

async fn settle_terminal(pool: &PgPool) -> TrialResult<Value> {
    seed(pool, 2, 4).await?;
    let mut dispatcher = Dispatcher::new("trial-terminal", pool.clone());
    let now = SystemClock::now_ms();
    let claims = dispatcher.run_cycle(now).await?;
    let claim = claims
        .decisions
        .iter()
        .find(|claim| claim.row.id == row_id(2))
        .ok_or("terminal-accounting row was not claimed")?;
    if claim.row.attempts != 5 {
        return Err(io::Error::other("terminal case did not begin on fifth attempt").into());
    }
    let row = claim.row.clone();
    let slot = claim.slot;
    let owner = row
        .lease_owner
        .clone()
        .ok_or("terminal lease owner missing")?;
    let outcome = dispatch_decision(
        &PgDecisionStore { pool },
        &LocalEffects {
            fail_execution: true,
        },
        &row,
        DispatchAttempt {
            owner_id: &owner,
            cycle_now_ms: now,
            clock: &SystemClock,
            lease_ms: LEASE_MS,
        },
    )
    .await
    .map_err(|error| io::Error::other(format!("terminal settlement failed: {error:?}")))?;
    let Outcome::Settled(Settled::Failed(failure)) = outcome else {
        return Err(io::Error::other(format!("expected terminal failure, got {outcome:?}")).into());
    };
    if !failure.terminal {
        return Err(io::Error::other("fifth unknown failure was not terminal").into());
    }
    dispatcher.release(slot);
    let (status, attempts, failure_occurrence, failure_code): (String, i32, i32, Option<String>) =
        sqlx::query_as("SELECT status, attempts, failure_occurrence, failure_code FROM factory_deferred_decisions WHERE id = $1::uuid")
            .bind(row_id(2)).fetch_one(pool).await?;
    if status != "failed"
        || attempts != 5
        || failure_occurrence != 1
        || failure_code.as_deref() != Some("unknown")
    {
        return Err(
            io::Error::other("terminal failure persisted with incorrect accounting").into(),
        );
    }
    Ok(
        json!({"status": status, "attempts": attempts, "failure_occurrence": failure_occurrence, "failure_code": failure_code}),
    )
}
