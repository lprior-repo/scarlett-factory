//! Disposable loopback PostgreSQL trial for M8 agent-turn admission recovery.
//!
//! This uses only the public admission API; it never runs an agent or contacts
//! a provider. A lease expiry is produced by waiting for the minimum public
//! lease, then a wholly fresh pool observes the unresolved outcome. The current
//! API intentionally has no operation that reconciles `outcome_unknown`, so
//! the machine-readable result reports that a post-reconciliation grant is
//! unsupported rather than bypassing the API with direct SQL.
//!
//! Requires a disposable local PostgreSQL server where the URL's role can
//! create and drop databases:
//!
//! ```text
//! SCARLETT_ADMISSION_RECOVERY_TRIAL_DISPOSABLE_DB=yes
//! SCARLETT_ADMISSION_RECOVERY_TRIAL_DATABASE_URL=postgres://...@localhost/...
//! ```

use std::error::Error;
use std::io;
use std::net::IpAddr;
use std::str::FromStr;
use std::time::Duration;

use scarlett_runtime::pg::agent_turn_admission::{
    AdmissionReceipt, AdmissionRequest, AdmissionState, ClaimOutcome, QueueAdmissionError,
    Settlement, admit_turn, begin_effect, claim_next_turn, ensure_admission_schema, read_admission,
    settle_admission_turn, thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};
use uuid::Uuid;

type TrialResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

const FIXTURE_DDL: &str = r#"
CREATE TABLE public.scarlett_threads (
    id text PRIMARY KEY,
    "resourceId" text NOT NULL,
    title text NOT NULL DEFAULT '',
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL DEFAULT now(),
    "updatedAt" timestamp without time zone NOT NULL DEFAULT now(),
    "createdAtZ" timestamp with time zone NOT NULL DEFAULT now(),
    "updatedAtZ" timestamp with time zone NOT NULL DEFAULT now()
);
CREATE TABLE public.scarlett_messages (
    id text PRIMARY KEY,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text NOT NULL,
    "createdAt" timestamp without time zone NOT NULL,
    "resourceId" text,
    "createdAtZ" timestamp with time zone DEFAULT now()
);
"#;

#[tokio::main]
async fn main() -> TrialResult<()> {
    let admin_options = disposable_database_options()?.database("postgres");
    let mut admin = PgConnection::connect_with(&admin_options).await?;
    let database = format!(
        "scratch_admission_recovery_{}_{}",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let schema = format!("admission_recovery_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&mut admin)
        .await?;

    let trial_options = admin_options.database(&database);
    let trial_schema = schema.clone();
    let trial =
        match tokio::spawn(
            async move { run_in_private_database(trial_options, &trial_schema).await },
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(source) => Err(io::Error::other(format!(
                "private-database trial task panicked or was cancelled: {source}"
            ))
            .into()),
        };
    let cleanup = sqlx::query(&format!(
        "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
    ))
    .execute(&mut admin)
    .await
    .map(|_| ());

    match (trial, cleanup) {
        (Ok(evidence), Ok(())) => {
            println!("{evidence}");
            Ok(())
        }
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error.into()),
        (Err(trial_error), Err(cleanup_error)) => Err(io::Error::other(format!(
            "trial failed ({trial_error}); scratch-database cleanup also failed ({cleanup_error})"
        ))
        .into()),
    }
}

fn disposable_database_options() -> TrialResult<PgConnectOptions> {
    if std::env::var("SCARLETT_ADMISSION_RECOVERY_TRIAL_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err(io::Error::other(
            "refusing to run without SCARLETT_ADMISSION_RECOVERY_TRIAL_DISPOSABLE_DB=yes and SCARLETT_ADMISSION_RECOVERY_TRIAL_DATABASE_URL",
        )
        .into());
    }
    let options = PgConnectOptions::from_str(&std::env::var(
        "SCARLETT_ADMISSION_RECOVERY_TRIAL_DATABASE_URL",
    )?)?;
    let host = options.get_host();
    if host != "localhost"
        && !host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
    {
        return Err(
            io::Error::other(format!("refusing non-loopback PostgreSQL host {host:?}")).into(),
        );
    }
    Ok(options)
}

async fn run_in_private_database(options: PgConnectOptions, schema: &str) -> TrialResult<String> {
    let mut setup = PgConnection::connect_with(&options).await?;
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(&mut setup)
        .await?;
    let trial = run_in_private_schema(options, schema).await;
    let cleanup = sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
        .execute(&mut setup)
        .await
        .map(|_| ());
    match (trial, cleanup) {
        (Ok(evidence), Ok(())) => Ok(evidence),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error.into()),
        (Err(trial_error), Err(cleanup_error)) => Err(io::Error::other(format!(
            "trial failed ({trial_error}); private-schema cleanup also failed ({cleanup_error})"
        ))
        .into()),
    }
}

async fn run_in_private_schema(options: PgConnectOptions, schema: &str) -> TrialResult<String> {
    let pool = connect_private_pool(options.clone(), schema, 4).await?;
    sqlx::raw_sql(FIXTURE_DDL).execute(&pool).await?;
    ensure_admission_schema(&pool).await?;

    let trial_pool = pool.clone();
    let trial_options = options.clone();
    let trial_schema = schema.to_owned();
    let outcome =
        match tokio::spawn(
            async move { run_trial(&trial_pool, trial_options, &trial_schema).await },
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(source) => Err(io::Error::other(format!(
                "admission recovery trial task panicked or was cancelled: {source}"
            ))
            .into()),
        };
    pool.close().await;
    outcome
}

async fn connect_private_pool(
    options: PgConnectOptions,
    schema: &str,
    max_connections: u32,
) -> TrialResult<PgPool> {
    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(move |connection, _meta| {
            let schema = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO \"{schema}\", public"))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    Ok(pool)
}

#[derive(serde::Serialize)]
struct Evidence {
    trial: &'static str,
    status: &'static str,
    disposable_database: bool,
    private_schema: bool,
    effect_expired: bool,
    fresh_pool_reconnected: bool,
    unresolved_state: &'static str,
    claims_while_effect_active: &'static str,
    claims_after_expiry: &'static str,
    successor_state_before_reconciliation: &'static str,
    successor_granted_before_reconciliation: bool,
    reconciliation_supported: bool,
    stale_settlement: &'static str,
    post_unknown_resumed_grants_supported: bool,
    valid_settlement_control: &'static str,
    grants_resumed_after_valid_settlement_control: bool,
}

async fn run_trial(
    initial_pool: &PgPool,
    pool_options: PgConnectOptions,
    schema: &str,
) -> TrialResult<String> {
    // Run the control while the initial pool is still open. The unknown-effect
    // phase closes it before reconnecting through a wholly fresh pool.
    let control = run_valid_settlement_control(initial_pool).await?;
    let unknown = run_unknown_effect_trial(initial_pool, pool_options, schema).await?;
    let evidence = Evidence {
        trial: "admission_recovery_trial",
        status: "passed",
        disposable_database: true,
        private_schema: true,
        effect_expired: true,
        fresh_pool_reconnected: true,
        unresolved_state: unknown.state,
        claims_while_effect_active: unknown.active_claim,
        claims_after_expiry: unknown.expired_claim,
        successor_state_before_reconciliation: unknown.successor_state,
        successor_granted_before_reconciliation: false,
        reconciliation_supported: false,
        stale_settlement: unknown.stale_settlement,
        post_unknown_resumed_grants_supported: false,
        valid_settlement_control: "known_failed",
        grants_resumed_after_valid_settlement_control: control,
    };
    Ok(serde_json::to_string(&evidence)?)
}

struct UnknownEffectEvidence {
    state: &'static str,
    active_claim: &'static str,
    expired_claim: &'static str,
    successor_state: &'static str,
    stale_settlement: &'static str,
}

async fn run_unknown_effect_trial(
    pool: &PgPool,
    options: PgConnectOptions,
    schema: &str,
) -> TrialResult<UnknownEffectEvidence> {
    const THREAD: &str = "trial-unknown-effect";
    const RESOURCE: &str = "trial-resource";
    scarlett_memory::ensure_thread(pool, THREAD, RESOURCE).await?;
    let first = admit(pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
    let second = admit(pool, THREAD, RESOURCE, json!({"turn": 2})).await?;
    let claimed = claim_next_turn(pool, RESOURCE, THREAD, "trial-owner-1", 60_000).await?;
    let (claimed_row, _) = match claimed {
        ClaimOutcome::Claimed(row, reclaimed) if !reclaimed => (row, reclaimed),
        other => return Err(failure("first turn was not freshly claimed", other).into()),
    };
    if claimed_row.admission_id != first.admission_id || claimed_row.generation != 1 {
        return Err(io::Error::other("first claim did not reserve generation one").into());
    }
    let permission = begin_effect(
        pool,
        RESOURCE,
        THREAD,
        &first.admission_id,
        1,
        "trial-owner-1",
        1_000,
    )
    .await?;
    let active_claim =
        claim_next_turn(pool, RESOURCE, THREAD, "trial-owner-active", 60_000).await?;
    match active_claim {
        ClaimOutcome::EffectInFlight(row)
            if row.admission_id == first.admission_id
                && row.state == AdmissionState::EffectStarted => {}
        other => return Err(failure("active effect did not fence successor", other).into()),
    }

    pool.close().await;
    tokio::time::sleep(Duration::from_millis(1_250)).await;
    let fresh_pool = connect_private_pool(options, schema, 4).await?;
    let expired_claim = claim_next_turn(
        &fresh_pool,
        RESOURCE,
        THREAD,
        "trial-owner-reconnected",
        60_000,
    )
    .await?;
    let unknown_row = match expired_claim {
        ClaimOutcome::Blocked(row)
            if row.admission_id == first.admission_id
                && row.state == AdmissionState::OutcomeUnknown =>
        {
            row
        }
        other => {
            fresh_pool.close().await;
            return Err(failure("expired effect did not become blocked unknown", other).into());
        }
    };
    let repeated = claim_next_turn(
        &fresh_pool,
        RESOURCE,
        THREAD,
        "trial-owner-still-blocked",
        60_000,
    )
    .await?;
    match repeated {
        ClaimOutcome::Blocked(row)
            if row.admission_id == first.admission_id
                && row.state == AdmissionState::OutcomeUnknown => {}
        other => {
            fresh_pool.close().await;
            return Err(failure("unknown effect was not durably blocked", other).into());
        }
    }
    let successor = read_admission(&fresh_pool, RESOURCE, THREAD, &second.admission_id)
        .await?
        .ok_or_else(|| io::Error::other("successor admission disappeared"))?;
    if successor.state != AdmissionState::Queued
        || thread_admission_depth(&fresh_pool, RESOURCE, THREAD).await? != 2
        || unknown_row.settled_at.is_some()
        || unknown_row.outcome_detail.is_some()
    {
        fresh_pool.close().await;
        return Err(io::Error::other(
            "unknown effect changed the successor, active depth, or terminal receipt projection",
        )
        .into());
    }

    let stale_settlement = settle_admission_turn(
        &fresh_pool,
        RESOURCE,
        THREAD,
        &permission,
        &Settlement::KnownFailed {
            detail: json!({"status": "late_known_failure"}),
        },
    )
    .await;
    match stale_settlement {
        Err(QueueAdmissionError::NotClaimed {
            state: AdmissionState::OutcomeUnknown,
        }) => {}
        other => {
            fresh_pool.close().await;
            return Err(io::Error::other(format!(
                "expected unknown effect settlement to stay fenced without reconciliation, got {other:?}"
            ))
            .into());
        }
    }
    fresh_pool.close().await;
    Ok(UnknownEffectEvidence {
        state: "outcome_unknown",
        active_claim: "effect_in_flight",
        expired_claim: "blocked",
        successor_state: "queued",
        stale_settlement: "rejected_not_claimed_outcome_unknown",
    })
}

async fn run_valid_settlement_control(pool: &PgPool) -> TrialResult<bool> {
    const THREAD: &str = "trial-valid-settlement-control";
    const RESOURCE: &str = "trial-resource";
    scarlett_memory::ensure_thread(pool, THREAD, RESOURCE).await?;
    let first = admit(pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
    let successor = admit(pool, THREAD, RESOURCE, json!({"turn": 2})).await?;
    let claimed = claim_next_turn(pool, RESOURCE, THREAD, "control-owner-1", 60_000).await?;
    match claimed {
        ClaimOutcome::Claimed(row, false) if row.admission_id == first.admission_id => {}
        other => return Err(failure("control first turn was not claimed", other).into()),
    }
    let permission = begin_effect(
        pool,
        RESOURCE,
        THREAD,
        &first.admission_id,
        1,
        "control-owner-1",
        60_000,
    )
    .await?;
    let receipt = settle_admission_turn(
        pool,
        RESOURCE,
        THREAD,
        &permission,
        &Settlement::KnownFailed {
            detail: json!({"status": "authoritative_failure"}),
        },
    )
    .await?;
    if receipt.state != AdmissionState::KnownFailed || receipt.already_settled {
        return Err(io::Error::other("valid known-failed settlement did not commit").into());
    }
    let resumed = claim_next_turn(pool, RESOURCE, THREAD, "control-owner-2", 60_000).await?;
    match resumed {
        ClaimOutcome::Claimed(row, false) if row.admission_id == successor.admission_id => Ok(true),
        other => Err(failure("successor was not granted after valid settlement", other).into()),
    }
}

async fn admit(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    payload: Value,
) -> TrialResult<scarlett_runtime::pg::agent_turn_admission::RedactedAdmission> {
    let receipt = admit_turn(
        pool,
        &AdmissionRequest {
            thread_id,
            resource_id,
            payload,
            retry_key: None,
        },
    )
    .await?;
    match receipt {
        AdmissionReceipt::Admitted(row) => Ok(row),
        AdmissionReceipt::Replayed(row) => Err(io::Error::other(format!(
            "expected fresh admission, got replay of {}",
            row.admission_id
        ))
        .into()),
    }
}

fn failure<T: std::fmt::Debug>(context: &str, outcome: T) -> io::Error {
    io::Error::other(format!("{context}: {outcome:?}"))
}
