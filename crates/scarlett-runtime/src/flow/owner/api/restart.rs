use crate::flow::steps::published;

use super::{ENGINE_VERSION, PgPool, StepKey, Uuid, invalid, store, valid_name};
use sqlx::{Postgres, Row, Transaction};

const MAX_IN_FLIGHT: i64 = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restarted {
    Missing,
    Settled(String),
    Owned,
    AwaitingTakeover(Vec<StepKey>),
    Idle,
    Resumed {
        requeued: Vec<StepKey>,
        failed: Vec<StepKey>,
    },
    Interrupted {
        requeued: Vec<StepKey>,
        failed: Vec<StepKey>,
        stopped: Vec<(StepKey, Stop)>,
    },
    Recovered {
        requeued: Vec<StepKey>,
        failed: Vec<StepKey>,
        stopped: Vec<(StepKey, Stop)>,
        completed: Vec<StepKey>,
    },
    Uncertain {
        requeued: Vec<StepKey>,
        failed: Vec<StepKey>,
        stopped: Vec<(StepKey, Stop)>,
        completed: Vec<StepKey>,
        unresolved: Vec<StepKey>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    Killed,
    Uncertain,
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
    local: bool,
}

async fn lock_in_flight(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Vec<InFlight>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT s.execution, s.firing, s.attempt,
                COALESCE(s.claim_until > clock_timestamp(), false) AS live,
                s.local_lease IS NOT NULL AS local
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
                local: row.try_get("local")?,
            })
        })
        .collect()
}

enum Outcome {
    Requeued,
    Failed,
    Stopped(Stop),
    Completed,
    Unresolved,
}

async fn outcome(tx: &mut Transaction<'_, Postgres>, key: StepKey) -> Result<Outcome, sqlx::Error> {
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

async fn recorded(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
) -> Result<Outcome, sqlx::Error> {
    let body: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
            .bind(key.run_id)
            .bind(format!(
                "step:{}:{}:{}",
                key.execution, key.firing, key.attempt
            ))
            .fetch_optional(&mut **tx)
            .await?;
    let Some(body) = body else {
        return Err(invalid("finished step has no recorded outcome"));
    };
    let value: serde_json::Value = serde_json::from_str(&store::codec::unpack(&body)?)
        .map_err(|_| invalid("invalid recorded step outcome"))?;
    let Some(class) = value.get("class") else {
        return Ok(Outcome::Completed);
    };
    match class.as_str() {
        Some("worker_lost" | "workspace_lost") => Ok(Outcome::Failed),
        Some("cancelled") => Ok(Outcome::Stopped(Stop::Cancelled)),
        Some("killed") => Ok(Outcome::Stopped(Stop::Killed)),
        Some("uncertain") => Ok(Outcome::Stopped(Stop::Uncertain)),
        _ => Err(invalid("unknown recorded step class")),
    }
}

pub async fn restart(pool: &PgPool, project: &str, run: Uuid) -> Result<Restarted, sqlx::Error> {
    if !valid_name(project) {
        return Err(invalid("invalid restart project"));
    }
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.run WHERE project_id = $1 AND run_id = $2)",
    )
    .bind(project)
    .bind(run)
    .fetch_one(pool)
    .await?;
    if !owned {
        return Ok(Restarted::Missing);
    }
    published::resolve(pool, Some(run), ENGINE_VERSION).await?;
    let mut tx = pool.begin().await?;
    let Some(locked) = lock_run(&mut tx, project, run).await? else {
        tx.rollback().await?;
        return Ok(Restarted::Missing);
    };
    if locked.status != "running" {
        tx.rollback().await?;
        return Ok(Restarted::Settled(locked.status));
    }
    let before = lock_in_flight(&mut tx, run).await?;
    if locked.leased || before.iter().any(|step| step.live) {
        tx.rollback().await?;
        return Ok(Restarted::Owned);
    }
    let local: Vec<StepKey> = before
        .iter()
        .filter(|step| step.local)
        .map(|step| step.key)
        .collect();
    if !local.is_empty() {
        tx.rollback().await?;
        return Ok(Restarted::AwaitingTakeover(local));
    }
    if before.is_empty() {
        tx.rollback().await?;
        return Ok(Restarted::Idle);
    }
    store::expiry::resolve_run(&mut tx, run, ENGINE_VERSION, MAX_IN_FLIGHT).await?;
    let mut requeued = Vec::new();
    let mut failed = Vec::new();
    let mut stopped = Vec::new();
    let mut completed = Vec::new();
    let mut unresolved = Vec::new();
    for step in before {
        match outcome(&mut tx, step.key).await? {
            Outcome::Requeued => requeued.push(step.key),
            Outcome::Failed => failed.push(step.key),
            Outcome::Stopped(stop) => stopped.push((step.key, stop)),
            Outcome::Completed => completed.push(step.key),
            Outcome::Unresolved => unresolved.push(step.key),
        }
    }
    sqlx::query(
        "SELECT pg_notify('scarlett_flow', r.shard::text) FROM flow.run r WHERE r.run_id = $1",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if unresolved.is_empty() {
        return Ok(if !completed.is_empty() {
            Restarted::Recovered {
                requeued,
                failed,
                stopped,
                completed,
            }
        } else if stopped.is_empty() {
            Restarted::Resumed { requeued, failed }
        } else {
            Restarted::Interrupted {
                requeued,
                failed,
                stopped,
            }
        });
    }
    Ok(Restarted::Uncertain {
        requeued,
        failed,
        stopped,
        completed,
        unresolved,
    })
}
