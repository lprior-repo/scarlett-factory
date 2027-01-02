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
    Cancelled,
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

#[derive(Default)]
struct Outcomes {
    requeued: Vec<StepKey>,
    failed: Vec<StepKey>,
    stopped: Vec<(StepKey, Stop)>,
    completed: Vec<StepKey>,
    unresolved: Vec<StepKey>,
}

impl Outcomes {
    fn push(&mut self, key: StepKey, outcome: Outcome) {
        match outcome {
            Outcome::Requeued => self.requeued.push(key),
            Outcome::Failed => self.failed.push(key),
            Outcome::Stopped(stop) => self.stopped.push((key, stop)),
            Outcome::Completed => self.completed.push(key),
            Outcome::Unresolved => self.unresolved.push(key),
        }
    }

    fn into_restarted(self) -> Restarted {
        if !self.unresolved.is_empty() {
            return Restarted::Uncertain {
                requeued: self.requeued,
                failed: self.failed,
                stopped: self.stopped,
                completed: self.completed,
                unresolved: self.unresolved,
            };
        }
        if !self.completed.is_empty() {
            return Restarted::Recovered {
                requeued: self.requeued,
                failed: self.failed,
                stopped: self.stopped,
                completed: self.completed,
            };
        }
        if self.stopped.is_empty() {
            Restarted::Resumed {
                requeued: self.requeued,
                failed: self.failed,
            }
        } else {
            Restarted::Interrupted {
                requeued: self.requeued,
                failed: self.failed,
                stopped: self.stopped,
            }
        }
    }
}

async fn classify_steps(
    tx: &mut Transaction<'_, Postgres>,
    before: Vec<InFlight>,
) -> Result<Outcomes, sqlx::Error> {
    let mut outcomes = Outcomes::default();
    for step in before {
        let result = outcome(tx, step.key).await?;
        outcomes.push(step.key, result);
    }
    Ok(outcomes)
}

async fn stall_before_root(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_as::<_, (Vec<u8>, i64)>(
        "SELECT g.body, GREATEST(0, floor(extract(epoch FROM (clock_timestamp() - r.created_at)) * 1000))::bigint
         FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
           AND r.status = 'running' AND r.execution = 0 AND r.next_seq = 0
           AND NOT EXISTS (SELECT 1 FROM flow.record WHERE run_id = r.run_id)
           AND NOT EXISTS (SELECT 1 FROM flow.step WHERE run_id = r.run_id)
           AND NOT EXISTS (SELECT 1 FROM flow.hold WHERE run_id = r.run_id)
           AND EXISTS (SELECT 1 FROM flow.inbox WHERE run_id = r.run_id AND dedupe_key = 'start' AND applied_at IS NULL)",
    ).bind(project).bind(run).bind(ENGINE_VERSION).fetch_optional(&mut **tx).await?;
    let Some((body, elapsed)) = row else { return Ok(false) };
    let graph: scarlett_flow::graph::Graph = serde_json::from_slice(&body)
        .map_err(|_| invalid("invalid workflow recovery"))?;
    let limit = graph.nodes.iter().filter_map(|node| node.run_stall_ms).find(|limit| *limit > 0);
    let Some(limit) = limit else { return Ok(false) };
    if u64::try_from(elapsed).map_err(|_| invalid("invalid elapsed time"))? < limit {
        return Ok(false);
    }
    sqlx::query("UPDATE flow.run SET status = 'stalled', result = $3, finished_at = clock_timestamp() WHERE project_id = $1 AND run_id = $2")
        .bind(project).bind(run).bind(store::codec::pack(r#"{"reason":"run_inactivity_timeout"}"#)?)
        .execute(&mut **tx).await?;
    sqlx::query("UPDATE flow.inbox SET applied_at = clock_timestamp() WHERE run_id = $1 AND applied_at IS NULL")
        .bind(run).execute(&mut **tx).await?;
    let parent: Option<Uuid> = sqlx::query_scalar("SELECT p.run_id FROM flow.run c JOIN flow.run p ON p.run_id = c.parent_run AND p.project_id = c.project_id WHERE c.project_id = $1 AND c.run_id = $2 AND p.status IN ('running','waiting-budget') FOR SHARE OF p")
        .bind(project).bind(run).fetch_optional(&mut **tx).await?;
    if let Some(parent) = parent {
        if !store::inbox::wake_parent(tx, parent, run, "stalled").await? {
            return Err(invalid("inbox dedupe collision"));
        }
    }
    Ok(true)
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
    if !matches!(locked.status.as_str(), "running" | "waiting-budget") {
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
        if stall_before_root(&mut tx, project, run).await? {
            tx.commit().await?;
            return Ok(Restarted::Cancelled);
        }
        tx.rollback().await?;
        return Ok(Restarted::Idle);
    }
    store::expiry::resolve_run(&mut tx, run, ENGINE_VERSION, MAX_IN_FLIGHT).await?;
    let outcomes = classify_steps(&mut tx, before).await?;
    sqlx::query(
        "SELECT pg_notify('scarlett_flow', r.shard::text) FROM flow.run r WHERE r.run_id = $1",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(outcomes.into_restarted())
}
