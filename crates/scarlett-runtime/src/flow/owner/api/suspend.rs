use super::{
    ENGINE_VERSION, PgPool, Postgres, StepKey, Transaction, Uuid, Value, codec, invalid, steps,
    store, valid_name,
};
use sqlx::Row;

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
    Truncated,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub items: Vec<Suspension>,
    pub complete: bool,
}

fn decode_job(bytes: &[u8]) -> Result<steps::Job, sqlx::Error> {
    serde_json::from_str::<steps::Job>(&codec::unpack(bytes)?)
        .map_err(|_| invalid("invalid wait step"))
}

const PAGE: i64 = 256;
const MAX_PAGES: usize = 16;

async fn wait_page(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    after: (i64, i32),
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query(
        "SELECT s.execution, s.firing, s.attempt, s.body
         FROM flow.step s
         JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution
                        AND r.shard = s.shard
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
           AND r.status IN ('running','waiting-budget') AND s.queue = 'wait' AND s.state = 'queued'
           AND s.signal IS NULL AND (s.firing, s.attempt) > ($5, $6)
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
    .bind(PAGE)
    .bind(after.0)
    .bind(after.1)
    .fetch_all(&mut **tx)
    .await
}

fn asks(run: Uuid, rows: &[sqlx::postgres::PgRow]) -> Result<Vec<Suspension>, sqlx::Error> {
    let mut found = Vec::new();
    for row in rows {
        let job = decode_job(row.try_get::<&[u8], _>("body")?)?;
        if job.kind == "ask" {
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
    }
    Ok(found)
}

pub async fn suspension_listing(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Listing, sqlx::Error> {
    if !valid_name(project) {
        return Err(invalid("invalid suspension project"));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut items = Vec::new();
    let mut after = (-1_i64, -1_i32);
    for _ in 0..MAX_PAGES {
        let rows = wait_page(&mut tx, project, run, after).await?;
        items.extend(asks(run, &rows)?);
        let Some(last) = rows.last() else {
            tx.commit().await?;
            return Ok(Listing {
                items,
                complete: true,
            });
        };
        after = (last.try_get("firing")?, last.try_get("attempt")?);
        if i64::try_from(rows.len()).map_or(false, |count| count < PAGE) {
            tx.commit().await?;
            return Ok(Listing {
                items,
                complete: true,
            });
        }
    }
    tx.commit().await?;
    Ok(Listing {
        items,
        complete: false,
    })
}

pub async fn suspensions(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Vec<Suspension>, sqlx::Error> {
    let listing = suspension_listing(pool, project, run).await?;
    if listing.complete {
        Ok(listing.items)
    } else {
        Err(invalid("too many waiting steps to list"))
    }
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
            let accepted = store::waits::answer_locked(&mut tx, project, key, &body).await?;
            if accepted {
                tx.commit().await?;
                Ok(Resumed::Accepted)
            } else {
                tx.rollback().await?;
                Ok(Resumed::NotSuspended)
            }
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
    if !matches!(status.as_str(), "running" | "waiting-budget") {
        return Ok(Decision::Final(Resumed::Ended(status)));
    }
    let cancelled: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id = $1 AND dedupe_key = concat('external:cancel:', $2::integer))",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .fetch_one(&mut **tx)
    .await?;
    if cancelled {
        return Ok(Decision::Final(Resumed::NotSuspended));
    }
    Ok(Decision::Queue)
}

async fn settled(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    body: &str,
) -> Result<Resumed, sqlx::Error> {
    let stored: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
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
    let listing = suspension_listing(pool, project, run).await?;
    match listing.items.as_slice() {
        [only] if listing.complete => resume(pool, project, only.key, data).await,
        [] if listing.complete => absent(pool, project, run).await,
        many if !listing.complete && many.len() < 2 => Ok(Resumed::Truncated),
        many => Ok(Resumed::Ambiguous(many.len())),
    }
}

async fn absent(pool: &PgPool, project: &str, run: Uuid) -> Result<Resumed, sqlx::Error> {
    let known: Option<String> = sqlx::query_scalar(
        "SELECT status FROM flow.run
         WHERE project_id = $1 AND run_id = $2 AND engine_version = $3",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(pool)
    .await?;
    Ok(match known {
        None => Resumed::Missing,
        Some(status) if !matches!(status.as_str(), "running" | "waiting-budget") => Resumed::Ended(status),
        Some(_) => Resumed::NotSuspended,
    })
}
