use serde_json::{Value, json};
use sqlx::{Error, PgPool, Row};
use uuid::Uuid;

const MAX_STEPS: usize = 10_000;

struct Step {
    firing: i64,
    attempt: i32,
    ready: i64,
    started: i64,
    finished: i64,
}

pub async fn replay_scheduler(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: i32,
    queue: &str,
    newest_first: bool,
) -> Result<Value, Error> {
    if project.is_empty() || queue.is_empty() || queue.len() > 128 || execution < 0 {
        return Err(Error::Protocol("invalid scheduler replay parameters".into()));
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.run WHERE project_id=$1 AND run_id=$2 AND execution=$3)")
        .bind(project).bind(run).bind(execution).fetch_one(pool).await?;
    if !exists { return Err(Error::RowNotFound); }
    let rows = sqlx::query("SELECT s.firing,s.attempt,s.claim_no,s.state, \
        (extract(epoch from s.created_at)*1000000)::bigint AS ready, \
        (extract(epoch from s.started_at)*1000000)::bigint AS started, \
        (extract(epoch from s.finished_at)*1000000)::bigint AS finished \
        FROM flow.step s JOIN flow.run r ON r.run_id=s.run_id AND r.execution=s.execution \
        WHERE r.project_id=$1 AND s.run_id=$2 AND s.execution=$3 AND s.queue=$4 \
        ORDER BY s.created_at,s.firing,s.attempt LIMIT 10001")
        .bind(project).bind(run).bind(execution).bind(queue).fetch_all(pool).await?;
    if rows.len() > MAX_STEPS { return Err(Error::Protocol("scheduler replay exceeds step limit".into())); }
    let mut steps = Vec::with_capacity(rows.len());
    for row in rows {
        let state: String = row.try_get("state")?;
        let claim: i64 = row.try_get("claim_no")?;
        let step = Step { firing: row.try_get("firing")?, attempt: row.try_get("attempt")?,
            ready: row.try_get("ready")?, started: row.try_get("started")?, finished: row.try_get("finished")? };
        if state != "done" || claim != 1 || step.started < step.ready || step.finished < step.started {
            return Err(Error::Protocol("scheduler replay requires completed single-claim steps".into()));
        }
        steps.push(step);
    }
    simulate(steps, newest_first)
}

fn simulate(mut pending: Vec<Step>, newest_first: bool) -> Result<Value, Error> {
    let mut now = pending.first().map(|step| step.ready).unwrap_or(0);
    let mut order = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let mut selected = pending.iter().enumerate().filter(|(_, step)| step.ready <= now)
            .map(|(index, _)| index);
        let index = if newest_first { selected.last() } else { selected.next() };
        let Some(index) = index else { now = pending[0].ready; continue };
        let step = pending.remove(index);
        let duration = step.finished.checked_sub(step.started).ok_or_else(|| Error::Protocol("invalid step duration".into()))?;
        let finish = now.checked_add(duration).ok_or_else(|| Error::Protocol("scheduler replay time overflow".into()))?;
        order.push(json!({"firing": step.firing, "attempt": step.attempt, "started_us": now, "finished_us": finish}));
        now = finish;
    }
    Ok(json!({"order": order, "model": "single worker, recorded ready times and service durations", "effects_executed": false}))
}
