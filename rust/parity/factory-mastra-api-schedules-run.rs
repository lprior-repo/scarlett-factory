use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::factory_mastra_api_agents::{agent_is_registered, agent_memory_resolution_threw};
use super::super::factory_mastra_api_workflows::{WorkflowRunStart, start_workflow_run};
use super::{ScheduleRow, database_error, native_json};

#[tracing::instrument(skip_all)]
pub(super) async fn handle(pool: &PgPool, row: ScheduleRow, headers: HeaderMap) -> Response {
    if row.target.0.get("type").and_then(Value::as_str) == Some("agent") {
        // The shipped Mastra constructor has no editor (src/mastra/index.ts:163-171),
        // so the worker's optional editor resolver is unavailable
        // (run-registry-CCh16a_c.js:73877-73897).
        let agent_id = row
            .target
            .0
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("undefined");
        let thread_id = row
            .target
            .0
            .get("threadId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let has_resource_id = row
            .target
            .0
            .get("resourceId")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty());
        let registered = agent_is_registered(agent_id);
        let scheduled_fire_at = chrono::Utc::now().timestamp_millis();
        let claim_id = format!("manual_{}_{}", row.id, scheduled_fire_at);
        let reason = if !registered {
            // The worker self-cleans the schedule row before recording the failure
            // (worker-3v9MNKg9.js:186).
            if let Err(error) = sqlx::query("DELETE FROM \"mastra_schedules\" WHERE id = $1")
                .bind(&row.id)
                .execute(pool)
                .await
            {
                tracing::debug!(%error, "could not self-clean missing-agent schedule");
            }
            Some(format!("agent \"{agent_id}\" no longer registered"))
        } else if thread_id.is_some() && has_resource_id && agent_memory_resolution_threw(agent_id)
        {
            // The worker calls getMemory() for a threaded run with a resource (worker-3v9MNKg9.js:283).
            // The registry records the original's getMemory() throwing without a tenant (the
            // tenant-gated memory of @mastra/code-sdk, credential-resolver.js:26-44); the error escapes
            // the worker and no trigger is recorded.
            None
        } else if thread_id.is_some() && !has_resource_id {
            // The worker rejects a thread without a resource before calling getMemory
            // (worker-3v9MNKg9.js:265-270).
            Some("resourceId required when threadId is set".to_owned())
        } else {
            // Without a controller session the agent's dynamic model fails
            // (code-sdk agents/model.js getDynamicModel) before any model request. The
            // schedule worker records that failure for threadless runs and for registered
            // agents without the tenant gate. workflow-builder has no memory, so the worker
            // skips the thread lookup and goes straight to sendSignal; that wake run fails
            // the same way (recorded against the original for threaded and threadless runs).
            // The sendSignal persistence/lease machinery itself is not ported.
            Some("No model available: this run started without a controller session context, so no model selection could be resolved.".to_owned())
        };
        if let Some(reason) = reason {
            record_agent_trigger(pool, &row.id, &claim_id, scheduled_fire_at, &reason).await;
        }
        return agent_schedule_response(&row.id, &claim_id, scheduled_fire_at, &headers);
    }

    let Some(workflow_id) = row.target.0.get("workflowId").and_then(Value::as_str) else {
        return database_error(&headers);
    };
    let scheduled_fire_at = chrono::Utc::now().timestamp_millis();
    let claim_id = format!("sched_{}_{}", row.id, scheduled_fire_at);
    let start = WorkflowRunStart {
        workflow_id,
        run_id: &claim_id,
        input_data: row.target.0.get("inputData").cloned(),
        initial_state: row.target.0.get("initialState").cloned(),
        request_context: row.target.0.get("requestContext").cloned(),
        resource_id: row.target.0.get("resourceId").and_then(Value::as_str),
        schedule_trigger: Some(json!({
            "scheduleId": row.id,
            "scheduledFireAt": scheduled_fire_at,
            "triggerKind": "manual",
        })),
    };
    if let Err(error) = start_workflow_run(pool, start).await {
        tracing::debug!(%error, "could not dispatch manual workflow schedule");
        return database_error(&headers);
    }
    if let Err(error) = sqlx::query(
        "INSERT INTO \"mastra_schedule_triggers\" (id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata) VALUES (gen_random_uuid()::text, $1, $2, $3, $3, 'published', NULL, 'manual', NULL, NULL)",
    )
    .bind(&row.id)
    .bind(&claim_id)
    .bind(scheduled_fire_at)
    .execute(pool)
    .await
    {
        tracing::debug!(%error, "could not record manual schedule trigger");
    }
    native_json(
        StatusCode::OK,
        json!({
            "scheduleId": row.id,
            "claimId": claim_id,
            "scheduledFireAt": scheduled_fire_at,
        }),
        &headers,
    )
}
fn agent_schedule_response(
    schedule_id: &str,
    claim_id: &str,
    scheduled_fire_at: i64,
    headers: &HeaderMap,
) -> Response {
    native_json(
        StatusCode::OK,
        json!({
            "scheduleId": schedule_id,
            "claimId": claim_id,
            "scheduledFireAt": scheduled_fire_at,
        }),
        headers,
    )
}

async fn record_agent_trigger(
    pool: &PgPool,
    schedule_id: &str,
    claim_id: &str,
    scheduled_fire_at: i64,
    error_message: &str,
) {
    let actual_fire_at = chrono::Utc::now().timestamp_millis();
    if let Err(error) = sqlx::query(
        "INSERT INTO \"mastra_schedule_triggers\" (id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata) VALUES (gen_random_uuid()::text, $1, $2, $3, $4, 'failed', $5, 'manual', NULL, NULL)",
    )
    .bind(schedule_id)
    .bind(claim_id)
    .bind(scheduled_fire_at)
    .bind(actual_fire_at)
    .bind(error_message)
    .execute(pool)
    .await
    {
        tracing::debug!(%error, "could not record failed manual agent schedule trigger");
    }
}
