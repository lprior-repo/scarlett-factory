use super::{
    ENGINE_VERSION, Event, FiringId, Outcome, PgPool, Postgres, Status, StepKey, Transaction,
    Value, codec, encode, integer, invalid, results, steps, store, valid_name,
};

pub(super) fn encode_answer(
    project: &str,
    key: StepKey,
    value: Value,
) -> Result<String, sqlx::Error> {
    if !valid_name(project) || !results::safe(&value) {
        return Err(invalid("invalid flow answer"));
    }
    let firing = integer::<u32>(key.firing).map_err(|_| invalid("invalid flow answer"))?;
    let attempt = integer::<u32>(key.attempt).map_err(|_| invalid("invalid flow answer"))?;
    encode(&Event::Finished {
        firing: FiringId::new(firing),
        attempt,
        outcome: Outcome::new(Status::Success, value),
    })
}

fn valid_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.len() <= 4096 && !text.trim().is_empty())
}

fn is_question(bytes: &[u8]) -> Result<bool, sqlx::Error> {
    let job = serde_json::from_str::<steps::Job>(&codec::unpack(bytes)?)
        .map_err(|_| invalid("invalid wait step"))?;
    let Some(question) = job.config.get("question") else {
        return Ok(false);
    };
    Ok(job.kind == "ask"
        && valid_text(question)
        && question
            .as_str()
            .is_some_and(|text| !text.chars().any(char::is_control))
        && job.node.len() <= 4096
        && !job.node.chars().any(char::is_control)
        && results::safe(&Value::String(job.node))
        && results::safe(question))
}

enum Question {
    Pending,
    Answered,
}

async fn question(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
) -> Result<Option<Question>, sqlx::Error> {
    let step = sqlx::query_as::<_, (Vec<u8>, bool)>(
        "SELECT s.body, s.state = 'done' FROM flow.step s
         WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
           AND s.queue = 'wait' AND s.state IN ('queued', 'done') AND s.signal IS NULL
           AND NOT EXISTS (SELECT 1 FROM flow.step newer
                           WHERE newer.run_id = s.run_id AND newer.execution = s.execution
                             AND newer.firing = s.firing AND newer.attempt > s.attempt)
           AND NOT EXISTS (SELECT 1 FROM flow.inbox i WHERE i.run_id = s.run_id
                           AND i.dedupe_key = $5)
         FOR UPDATE OF s",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(format!("external:cancel:{}", key.execution))
    .fetch_optional(&mut **tx)
    .await?;
    let Some((bytes, done)) = step else {
        return Ok(None);
    };
    if !is_question(&bytes)? {
        return Ok(None);
    }
    Ok(Some(if done {
        Question::Answered
    } else {
        Question::Pending
    }))
}

pub async fn answer_execution(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    value: Value,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let accepted = answer_execution_in(&mut tx, project, key, value).await?;
    if accepted {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(accepted)
}

pub async fn answer_execution_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: StepKey,
    value: Value,
) -> Result<bool, sqlx::Error> {
    if !valid_text(&value) {
        return Err(invalid("invalid flow answer"));
    }
    // A negative key can never name a live step; reject it as a plain miss
    // rather than letting it fall through to the run fence.
    if key.execution < 0 || key.firing < 0 || key.attempt < 0 {
        return Ok(false);
    }
    let body = encode_answer(project, key, value)?;
    // The run row lock serializes this answer against owner ticks, cancels
    // and restarts: whoever locks the run row first wins, and every check
    // below is re-validated under that lock. A missing run, a wrong project
    // or a wrong engine version is therefore a miss, not an error.
    let Some((execution, status)) = sqlx::query_as::<_, (i32, String)>(
        "SELECT r.execution, r.status FROM flow.run r
         JOIN flow.shard h USING (shard, engine_version)
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
         FOR NO KEY UPDATE OF r",
    )
    .bind(project)
    .bind(key.run_id)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    // Stale (or future) executions never match the current execution.
    if !super::fence::permits(true, key.execution, execution)
        || !matches!(status.as_str(), "running" | "success" | "failed")
    {
        return Ok(false);
    }
    match question(tx, key).await? {
        // Recovery / duplicate: the step is already done, so the answer is
        // accepted only when the durably stored body is exactly this one.
        // A second answer with a different body, or a step done by a
        // timeout, is a miss and leaves the first answer untouched.
        Some(Question::Answered) => store::waits::matches_answer(tx, key, &body).await,
        // Pending under the run lock: answer_locked re-checks the step row
        // (state='queued', no due timeout, no queued control) atomically,
        // so the first answer to lock the step wins.
        Some(Question::Pending) if status == "running" => {
            store::waits::answer_locked(tx, project, key, &body).await
        }
        _ => Ok(false),
    }
}
