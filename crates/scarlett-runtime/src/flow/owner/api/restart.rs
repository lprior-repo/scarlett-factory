
use super::{ENGINE_VERSION, PgPool, StepKey, Uuid, invalid, store, valid_name};
use sqlx::Row;

const SWEEP_BATCH: i64 = 256;
const MAX_SWEEPS: usize = 64;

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
}

struct Pinned {
    shard: i16,
    status: String,
    leased: bool,
}

async fn pinned(pool: &PgPool, project: &str, run: Uuid) -> Result<Option<Pinned>, sqlx::Error> {
    let Some(row) = sqlx::query(
        "SELECT r.shard, r.status, r.engine_version,
                COALESCE(h.lease_until > clock_timestamp(), false) AS leased
         FROM flow.run r
         JOIN flow.shard h ON h.shard = r.shard AND h.engine_version = r.engine_version
         WHERE r.project_id = $1 AND r.run_id = $2",
    )
    .bind(project)
    .bind(run)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    if row.try_get::<i32, _>("engine_version")? != ENGINE_VERSION {
        return Err(invalid("run definition is not pinned to this engine"));
    }
    Ok(Some(Pinned {
        shard: row.try_get("shard")?,
        status: row.try_get("status")?,
        leased: row.try_get("leased")?,
    }))
}

async fn in_flight(pool: &PgPool, run: Uuid) -> Result<Vec<(StepKey, bool)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT s.execution, s.firing, s.attempt,
                s.local_lease IS NOT NULL OR s.claim_until > clock_timestamp() AS live
         FROM flow.step s JOIN flow.run r USING (run_id, execution)
         WHERE s.run_id = $1 AND s.state = 'running' ORDER BY s.firing, s.attempt",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    let mut steps = Vec::with_capacity(rows.len());
    for row in rows {
        let key = StepKey {
            run_id: run,
            execution: row.try_get("execution")?,
            firing: row.try_get("firing")?,
            attempt: row.try_get("attempt")?,
        };
        steps.push((key, row.try_get::<bool, _>("live")?));
    }
    Ok(steps)
}

async fn state_of(pool: &PgPool, key: StepKey) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_optional(pool)
    .await
}

pub async fn restart(pool: &PgPool, project: &str, run: Uuid) -> Result<Restarted, sqlx::Error> {
    if !valid_name(project) {
        return Err(invalid("invalid restart project"));
    }
    let Some(found) = pinned(pool, project, run).await? else {
        return Ok(Restarted::Missing);
    };
    if found.status != "running" {
        return Ok(Restarted::Settled(found.status));
    }
    let before = in_flight(pool, run).await?;
    if found.leased || before.iter().any(|(_, live)| *live) {
        return Ok(Restarted::Owned);
    }
    if before.is_empty() {
        return Ok(Restarted::Idle);
    }
    for _ in 0..MAX_SWEEPS {
        let resolved = store::expiry::sweep_version(pool, SWEEP_BATCH, ENGINE_VERSION).await?;
        if i64::try_from(resolved).map_or(true, |count| count < SWEEP_BATCH) {
            break;
        }
    }
    let mut requeued = Vec::new();
    let mut failed = Vec::new();
    for (key, _) in before {
        match state_of(pool, key).await?.as_deref() {
            Some("queued") => requeued.push(key),
            Some("done") => failed.push(key),
            _ => {}
        }
    }
    sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
        .bind(found.shard.to_string())
        .execute(pool)
        .await?;
    if requeued.is_empty() && failed.is_empty() {
        return Ok(Restarted::Idle);
    }
    Ok(Restarted::Resumed { requeued, failed })
}
