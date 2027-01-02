use super::{ApiRunError, Scope, Stage, invalid, load_in, read_transaction};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Receipt {
    provider: Option<String>,
    model: Option<String>,
    input_tokens: i64,
    cached_input_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    finished_at: Option<DateTime<Utc>>,
}

async fn receipt(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run: Uuid,
    execution: i32,
    stage: &Stage,
) -> Result<Option<Receipt>, ApiRunError> {
    let attempt = i32::try_from(stage.attempt).map_err(|_| invalid("invalid attempt"))?;
    Ok(sqlx::query_as::<_, Receipt>(
        "SELECT r.provider, r.model, r.input_tokens, r.cached_input_tokens,
                r.cache_write_tokens, r.finished_at
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         JOIN flow.model_receipt r ON r.run_id = f.run_id AND r.execution = f.execution
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
           AND r.execution = $4 AND r.firing = $5 AND r.attempt = $6
           AND r.input_tokens IS NOT NULL",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .bind(execution)
    .bind(i64::from(stage.firing))
    .bind(attempt)
    .fetch_optional(&mut **tx)
    .await?)
}

fn unavailable(stage: &Stage) -> Value {
    let (reason, message) = if stage.handler == "agent" {
        ("not_observed", "No context-window snapshot has been observed for this stage.")
    } else {
        ("not_agent_stage", "Context-window data is only available for agent stages.")
    };
    json!({
        "stage_id": stage.id,
        "available": false,
        "unavailable_reason": reason,
        "provider": null,
        "model": null,
        "context_window_tokens": null,
        "input_tokens": null,
        "usage_percent": null,
        "count_method": null,
        "generated_at": null,
        "event_seq": null,
        "staleness": "unavailable",
        "breakdown": [],
        "warnings": [{"code": reason, "message": message}],
    })
}

fn snapshot(stage: &Stage, observed: Receipt) -> Result<Value, ApiRunError> {
    let count = |value: i64| u64::try_from(value).map_err(|_| invalid("invalid token count"));
    let input = count(observed.input_tokens)?
        .checked_add(count(observed.cached_input_tokens.map_or(0, |value| value))?)
        .and_then(|total| {
            let write = u64::try_from(observed.cache_write_tokens.map_or(0, |value| value)).ok()?;
            total.checked_add(write)
        })
        .ok_or_else(|| invalid("invalid receipt input count"))?;
    Ok(json!({
        "stage_id": stage.id,
        "available": true,
        "unavailable_reason": null,
        "provider": observed.provider,
        "model": observed.model,
        "context_window_tokens": null,
        "input_tokens": input,
        "usage_percent": null,
        "count_method": null,
        "generated_at": observed.finished_at,
        "event_seq": null,
        "staleness": "stored",
        "breakdown": [],
        "warnings": [{"code": "receipt_usage_only", "message": "Input tokens come from the stored model response; context capacity and category breakdown were not recorded."}],
    }))
}

pub async fn context_window(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    stage_id: &str,
) -> Result<Option<Value>, ApiRunError> {
    let mut tx = read_transaction(pool).await?;
    let (loaded, execution) = load_in(&mut tx, scope, run, false)
        .await?
        .ok_or(ApiRunError::NotFound)?;
    let Some(stage) = loaded.projection.stages.iter().find(|stage| stage.id == stage_id) else {
        tx.commit().await?;
        return Ok(None);
    };
    let result = if stage.handler == "agent" {
        match receipt(&mut tx, scope, run, execution, stage).await? {
            Some(observed) => snapshot(stage, observed)?,
            None => unavailable(stage),
        }
    } else {
        unavailable(stage)
    };
    tx.commit().await?;
    Ok(Some(result))
}
