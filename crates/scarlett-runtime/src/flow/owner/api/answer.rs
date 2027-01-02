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

fn question_spec(bytes: &[u8]) -> Result<Option<scarlett_flow::question::QuestionSpec>, sqlx::Error> {
    let job = serde_json::from_str::<steps::Job>(&codec::unpack(bytes)?)
        .map_err(|_| invalid("invalid wait step"))?;
    let Some(question) = job.config.get("question") else {
        return Ok(None);
    };
    let valid = job.kind == "ask"
        && valid_text(question)
        && question
            .as_str()
            .is_some_and(|text| !text.chars().any(char::is_control))
        && job.node.len() <= 4096
        && !job.node.chars().any(char::is_control)
        && results::safe(&Value::String(job.node))
        && results::safe(question);
    if !valid {
        return Ok(None);
    }
    let settings = job.config.as_object().ok_or_else(|| invalid("invalid question settings"))?;
    let spec = scarlett_flow::question::QuestionSpec::from_settings(settings)
        .map_err(|_| invalid("invalid question settings"))?;
    Ok(Some(spec))
}

enum Question {
    Pending(scarlett_flow::question::QuestionSpec),
    Answered(scarlett_flow::question::QuestionSpec),
}

async fn question(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: StepKey,
) -> Result<Option<Question>, sqlx::Error> {
    let step = sqlx::query_as::<_, (Vec<u8>, bool)>(
        "SELECT s.body, s.state = 'done' FROM flow.step s
         JOIN flow.run r ON r.run_id = s.run_id AND r.project_id = $6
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
    .bind(project)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((bytes, done)) = step else {
        return Ok(None);
    };
    let Some(spec) = question_spec(&bytes)? else {
        return Ok(None);
    };
    Ok(Some(if done {
        Question::Answered(spec)
    } else {
        Question::Pending(spec)
    }))
}

pub async fn answer_execution(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    value: Value,
    actor: &crate::api_runs::control::Actor,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let accepted = answer_execution_in(&mut tx, project, key, value, actor).await?;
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
    actor: &crate::api_runs::control::Actor,
) -> Result<bool, sqlx::Error> {
    let size = match &value {
        Value::String(text) => text.len(),
        _ => serde_json::to_vec(&value).map_err(|_| invalid("invalid flow answer"))?.len(),
    };
    if !results::safe(&value) || size > 4096 {
        return Err(invalid("invalid flow answer"));
    }
    let (execution, status, drivable) = sqlx::query_as::<_, (i32, String, bool)>(
        "SELECT r.execution, r.status,
                r.engine_version IS NOT DISTINCT FROM $3 AND EXISTS (
                    SELECT 1 FROM flow.shard h
                    WHERE h.shard = r.shard AND h.engine_version = r.engine_version)
         FROM flow.run r
         WHERE r.project_id = $1 AND r.run_id = $2
         FOR NO KEY UPDATE OF r",
    )
    .bind(project)
    .bind(key.run_id)
    .bind(ENGINE_VERSION)
    .fetch_one(&mut **tx)
    .await?;
    if !drivable
        || key.execution < 0
        || key.firing < 0
        || key.attempt < 0
        || !super::fence::permits(true, key.execution, execution)
        || !matches!(status.as_str(), "running" | "waiting-budget" | "success" | "failed")
    {
        return Ok(false);
    }
    let question = question(tx, project, key).await?;
    let spec = match &question {
        Some(Question::Answered(spec) | Question::Pending(spec)) => spec,
        None => return Ok(false),
    };
    if value.as_str().is_some_and(|text| text.trim().is_empty()) || spec.validate_answer(&value).is_err() {
        return Err(invalid("invalid answer for question type or option"));
    }
    let body = encode_answer(project, key, value)?;
    match question {
        Some(Question::Answered(_)) => store::waits::matches_answer(tx, key, &body).await,
        Some(Question::Pending(_)) if matches!(status.as_str(), "running" | "waiting-budget") => {
            let accepted = store::waits::answer_locked(tx, project, key, &body).await?;
            if accepted {
                let step = format!("{}:{}:{}", key.execution, key.firing, key.attempt);
                super::audit::record_intervention(tx, project, key.run_id, Some(&step), "answer", actor).await?;
            }
            Ok(accepted)
        }
        _ => Ok(false),
    }
}
