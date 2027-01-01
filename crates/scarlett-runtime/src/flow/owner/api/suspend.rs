
use super::{
    ENGINE_VERSION, PgPool, Postgres, StepKey, Transaction, Value, Uuid, codec, invalid, steps,
    store, valid_name,
};
use sqlx::Row;

const MAX_SUSPENSIONS: i64 = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct Suspension {
    pub key: StepKey,
    pub node: String,
    pub payload: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resumed {
    Accepted,
    Duplicate,
    Conflict,
    Stale,
    NotSuspended,
    Missing,
    Ended(String),
    Ambiguous(usize),
}

fn decode_job(bytes: &[u8]) -> Result<steps::Job, sqlx::Error> {
    serde_json::from_str::<steps::Job>(&codec::unpack(bytes)?).map_err(|_| invalid("invalid wait step"))
}

pub async fn suspensions(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Vec<Suspension>, sqlx::Error> {
    if !valid_name(project) {
        return Err(invalid("invalid suspension project"));
    }
    let rows = sqlx::query(
        "SELECT s.execution, s.firing, s.attempt, s.body
         FROM flow.step s
         JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution
                        AND r.shard = s.shard
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
           AND r.status = 'running' AND s.queue = 'wait' AND s.state = 'queued'
           AND s.signal IS NULL
           AND NOT EXISTS (SELECT 1 FROM flow.step n WHERE n.run_id = s.run_id
                           AND n.execution = s.execution AND n.firing = s.firing
                           AND n.attempt > s.attempt)
           AND NOT EXISTS (SELECT 1 FROM flow.inbox i WHERE i.run_id = s.run_id
                           AND i.dedupe_key = concat('external:cancel:', s.execution))
         ORDER BY s.firing, s.attempt LIMIT $4",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .bind(MAX_SUSPENSIONS)
    .fetch_all(pool)
    .await?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let job = decode_job(row.try_get::<&[u8], _>("body")?)?;
        if job.kind != "ask" {
            continue;
        }
        found.push(Suspension {
            key: StepKey {
                run_id: run,
                execution: row.try_get("execution")?,
                firing: row.try_get("firing")?,
                attempt: row.try_get("attempt")?,
            },
            node: job.node,
            payload: job.config,
        });
    }
    Ok(found)
}

fn resume_body(project: &str, key: StepKey, data: Value) -> Result<String, sqlx::Error> {
    super::answer::encode_answer(project, key, data)
}

fn answer_key(key: StepKey) -> String {
    format!("step:{}:{}:{}", key.execution, key.firing, key.attempt)
}

pub async fn resume(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    data: Value,
) -> Result<Resumed, sqlx::Error> {
    if !valid_name(project) {
        return Err(invalid("invalid resume project"));
    }
    if key.execution < 0 || key.firing < 0 || key.attempt < 0 {
        return Ok(Resumed::Stale);
    }
    let body = resume_body(project, key, data)?;
    let mut tx = pool.begin().await?;
    let Some((execution, status)) = sqlx::query_as::<_, (i32, String)>(
        "SELECT r.execution, r.status FROM flow.run r
         JOIN flow.shard h USING (shard, engine_version)
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
         FOR NO KEY UPDATE OF r",
    )
    .bind(project)
    .bind(key.run_id)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut *tx)
    .await?
    else {
        tx.rollback().await?;
        return Ok(Resumed::Missing);
    };
    if !super::fence::permits(true, key.execution, execution) {
        tx.rollback().await?;
        return Ok(Resumed::Stale);
    }
    let verdict = decide(&mut tx, key, status, &body).await?;
    match verdict {
        Decision::Queue => {
            let accepted = store::waits::answer_locked(tx, project, key, &body).await?;
            Ok(if accepted {
                Resumed::Accepted
            } else {
                Resumed::NotSuspended
            })
        }
        Decision::Final(result) => {
            tx.rollback().await?;
            Ok(result)
        }
    }
}

enum Decision {
    Queue,
    Final(Resumed),
}

async fn decide(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    status: String,
    body: &str,
) -> Result<Decision, sqlx::Error> {
    let Some((state, step_body, superseded)) = sqlx::query_as::<_, (String, Vec<u8>, bool)>(
        "SELECT s.state, s.body,
                EXISTS (SELECT 1 FROM flow.step n WHERE n.run_id = s.run_id
                        AND n.execution = s.execution AND n.firing = s.firing
                        AND n.attempt > s.attempt)
         FROM flow.step s
         WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
           AND s.queue = 'wait' AND s.signal IS NULL
         FOR UPDATE OF s",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Decision::Final(Resumed::NotSuspended));
    };
    if superseded || decode_job(&step_body)?.kind != "ask" {
        return Ok(Decision::Final(Resumed::NotSuspended));
    }
    if state == "done" {
        return Ok(Decision::Final(settled(tx, key, body).await?));
    }
    if state != "queued" {
        return Ok(Decision::Final(Resumed::NotSuspended));
    }
    if status != "running" {
        return Ok(Decision::Final(Resumed::Ended(status)));
    }
    Ok(Decision::Queue)
}

async fn settled(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    body: &str,
) -> Result<Resumed, sqlx::Error> {
    let stored: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2",
    )
    .bind(key.run_id)
    .bind(answer_key(key))
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match stored {
        Some(bytes) if bytes == codec::pack(body)? => Resumed::Duplicate,
        Some(_) => Resumed::Conflict,
        None => Resumed::NotSuspended,
    })
}

pub async fn resume_only(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    data: Value,
) -> Result<Resumed, sqlx::Error> {
    let live = suspensions(pool, project, run).await?;
    match live.as_slice() {
        [only] => resume(pool, project, only.key, data).await,
        [] => {
            let known: Option<String> = sqlx::query_scalar(
                "SELECT status FROM flow.run WHERE project_id = $1 AND run_id = $2",
            )
            .bind(project)
            .bind(run)
            .fetch_optional(pool)
            .await?;
            Ok(match known {
                None => Resumed::Missing,
                Some(status) if status != "running" => Resumed::Ended(status),
                Some(_) => Resumed::NotSuspended,
            })
        }
        many => Ok(Resumed::Ambiguous(many.len())),
    }
}
