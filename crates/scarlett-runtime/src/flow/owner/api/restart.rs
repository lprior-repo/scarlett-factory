use super::{ENGINE_VERSION, PgPool, StepKey, Uuid, invalid, store, valid_name};
use sqlx::{Postgres, Row, Transaction};

const MAX_IN_FLIGHT: i64 = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restarted {
    Missing,
    Settled(String),
    Owned,
    Idle,
    Resumed {
        requeued: Vec<StepKey>,
        failed: Vec<StepKey>,
    },
    Uncertain {
        requeued: Vec<StepKey>,
        failed: Vec<StepKey>,
        completed: Vec<StepKey>,
        unresolved: Vec<StepKey>,
    },
}

struct Locked {
    status: String,
    leased: bool,
}

async fn lock_run(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Option<Locked>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT r.status, COALESCE(h.lease_until > clock_timestamp(), false) AS leased
         FROM flow.run r
         JOIN flow.shard h ON h.shard = r.shard AND h.engine_version = r.engine_version
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
         FOR NO KEY UPDATE OF r FOR SHARE OF h",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        Ok(Locked {
            status: row.try_get("status")?,
            leased: row.try_get("leased")?,
        })
    })
    .transpose()
}

struct InFlight {
    key: StepKey,
    live: bool,
}

async fn lock_in_flight(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Vec<InFlight>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT s.execution, s.firing, s.attempt,
                s.local_lease IS NOT NULL OR s.claim_until > clock_timestamp() AS live
         FROM flow.step s JOIN flow.run r USING (run_id, execution)
         WHERE s.run_id = $1 AND s.state = 'running'
         ORDER BY s.firing, s.attempt LIMIT $2 FOR UPDATE OF s",
    )
    .bind(run)
    .bind(MAX_IN_FLIGHT)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(InFlight {
                key: StepKey {
                    run_id: run,
                    execution: row.try_get("execution")?,
                    firing: row.try_get("firing")?,
                    attempt: row.try_get("attempt")?,
                },
                live: row.try_get("live")?,
            })
        })
        .collect()
}

enum Outcome {
    Requeued,
    Failed,
    Completed,
    Unresolved,
}

async fn outcome(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
) -> Result<Outcome, sqlx::Error> {
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&mut **tx)
    .await?;
    match state.as_str() {
        "queued" => Ok(Outcome::Requeued),
        "running" => Ok(Outcome::Unresolved),
        _ => recorded(tx, key).await,
    }
}

async fn recorded(tx: &mut Transaction<'_, Postgres>, key: StepKey) -> Result<Outcome, sqlx::Error> {
    let body: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2",
    )
    .bind(key.run_id)
    .bind(format!("step:{}:{}:{}", key.execution, key.firing, key.attempt))
    .fetch_optional(&mut **tx)
    .await?;
    let Some(body) = body else {
        return Err(invalid("finished step has no recorded outcome"));
    };
    let value: serde_json::Value = serde_json::from_str(&store::codec::unpack(&body)?)
        .map_err(|_| invalid("invalid recorded step outcome"))?;
    Ok(if value.get("class").is_some() {
        Outcome::Failed
    } else {
        Outcome::Completed
    })
}

pub async fn restart(pool: &PgPool, project: &str, run: Uuid) -> Result<Restarted, sqlx::Error> {
    if !valid_name(project) {
        return Err(invalid("invalid restart project"));
    }
    let mut tx = pool.begin().await?;
    let Some(locked) = lock_run(&mut tx, project, run).await? else {
        return Ok(Restarted::Missing);
    };
    if locked.status != "running" {
        return Ok(Restarted::Settled(locked.status));
    }
    let before = lock_in_flight(&mut tx, run).await?;
    if locked.leased || before.iter().any(|step| step.live) {
        return Ok(Restarted::Owned);
    }
    if before.is_empty() {
        return Ok(Restarted::Idle);
    }
    store::expiry::resolve_run(&mut tx, run, ENGINE_VERSION, MAX_IN_FLIGHT).await?;
    let mut requeued = Vec::new();
    let mut failed = Vec::new();
    let mut completed = Vec::new();
    let mut unresolved = Vec::new();
    for step in before {
        match outcome(&mut tx, step.key).await? {
            Outcome::Requeued => requeued.push(step.key),
            Outcome::Failed => failed.push(step.key),
            Outcome::Completed => completed.push(step.key),
            Outcome::Unresolved => unresolved.push(step.key),
        }
    }
    sqlx::query("SELECT pg_notify('scarlett_flow', r.shard::text) FROM flow.run r WHERE r.run_id = $1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if completed.is_empty() && unresolved.is_empty() {
        return Ok(Restarted::Resumed { requeued, failed });
    }
    Ok(Restarted::Uncertain {
        requeued,
        failed,
        completed,
        unresolved,
    })
}
