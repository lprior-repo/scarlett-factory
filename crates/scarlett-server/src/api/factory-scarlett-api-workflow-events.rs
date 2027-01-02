use super::super::is_processor_workflow;
use super::{
    MountedRun, StartError, begin_execution, checked_detail, checkpoint_failure, claim_execution,
    error, final_stream_status, native_json, persist_replay, processor_run,
    release_workflow_checkpoint_in_tx, workflow_execution_body,
};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

pub(in super::super) async fn receive(
    pool: &PgPool,
    workflows: &Value,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let envelope = match workflow_execution_body(request, headers, false).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let invalid = || error(StatusCode::BAD_REQUEST, "Invalid input", headers);
    let event = &envelope["event"];
    let (Some(id), Some(kind), Some(run_id), Some(timestamp), Some(workflow_id)) = (
        event["id"].as_str(),
        event["type"].as_str(),
        event["runId"].as_str(),
        event["createdAt"].as_str(),
        event["data"]["workflowId"].as_str(),
    ) else {
        return invalid();
    };
    if id.is_empty()
        || run_id.is_empty()
        || workflow_id.is_empty()
        || ["index", "deliveryAttempt"]
            .iter()
            .any(|field| event.get(*field).is_some_and(|v| !v.is_number()))
    {
        return invalid();
    }
    if DateTime::parse_from_rfc3339(timestamp).is_err() {
        return error(StatusCode::BAD_REQUEST, "Invalid createdAt", headers);
    }
    if matches!(kind, "workflow.suspend" | "workflow.resume") {
        return error(
            StatusCode::BAD_REQUEST,
            "Unsupported workflow event",
            headers,
        );
    }
    let data = &event["data"];
    if data.get("runId").is_some_and(|id| id != run_id) {
        return error(
            StatusCode::BAD_REQUEST,
            "Workflow event does not match its run",
            headers,
        );
    }
    let Some(workflow) = workflows
        .get(workflow_id)
        .filter(|_| is_processor_workflow(workflow_id))
    else {
        return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
    };
    let project = match super::super::project_scope::resolve(pool, headers).await {
        Ok(project) => project,
        Err(response) => return response,
    };
    let project_id = project.project_id.to_string();
    let run = MountedRun {
        pool,
        workflow_id,
        workflow,
        run_id,
        project_id: Some(&project_id),
    };
    match process(run, kind, data, headers).await {
        Ok(()) => native_json(StatusCode::OK, json!({"ok":true}), headers),
        Err(EventError::Rejected(status, reason)) => error(status, reason, headers),
        Err(EventError::Execution(cause)) => {
            checkpoint_failure(cause, "Error receiving workflow event", headers)
        }
    }
}

enum EventError {
    Rejected(StatusCode, &'static str),
    Execution(StartError),
}

impl From<StartError> for EventError {
    fn from(cause: StartError) -> Self {
        Self::Execution(cause)
    }
}

async fn process(
    run: MountedRun<'_>,
    kind: &str,
    data: &Value,
    headers: &HeaderMap,
) -> Result<(), EventError> {
    use EventError::Rejected;
    let mut tx = begin_execution(run.pool).await.map_err(StartError::from)?;
    let owner_id = uuid::Uuid::new_v4().to_string();
    let fence = claim_execution(&mut tx, run.workflow_id, run.run_id, &owner_id).await?;
    let row: Option<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT status, COALESCE(header->($3::text) = 'true'::jsonb, false),
            ("resourceId" IS NULL OR "resourceId" = 'local') FROM public.scarlett_workflow_runs
            WHERE workflow_name = $1 AND run_id = $2 AND project_id = $4 FOR NO KEY UPDATE"#,
    )
    .bind(run.workflow_id)
    .bind(run.run_id)
    .bind(super::NATIVE_ORIGIN)
    .bind(run.project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(StartError::from)?;
    let Some((status, native, local)) = row else {
        return Err(Rejected(StatusCode::NOT_FOUND, "Workflow run not found"));
    };
    if !local {
        return Err(Rejected(
            StatusCode::FORBIDDEN,
            "Workflow run access denied",
        ));
    }
    if !native {
        return Err(StartError::ForeignRun.into());
    }
    super::check_engine_pin(&mut tx, run, None).await?;
    if !matches!(
        kind,
        "workflow.start"
            | "workflow.step.run"
            | "workflow.step.end"
            | "workflow.end"
            | "workflow.cancel"
            | "workflow.fail"
    ) {
        return Err(Rejected(
            StatusCode::BAD_REQUEST,
            "Unsupported workflow event",
        ));
    }
    if final_stream_status(&status) {
        return Ok(());
    }
    let mut snapshot = checked_detail(&mut tx, run.workflow_id, run.run_id, run.project_id)
        .await?
        .snapshot;
    let now = Utc::now();
    let mismatch = || {
        Rejected(
            StatusCode::CONFLICT,
            "Workflow event does not match its checkpoint",
        )
    };
    let result = match kind {
        "workflow.start" if status == "pending" => {
            let previous = &data["prevResult"];
            if previous["status"] != "success" || previous.get("output").is_none() {
                return Err(Rejected(StatusCode::BAD_REQUEST, "Invalid start result"));
            }
            if let Some(state) = data.get("initialState") {
                snapshot["value"] = state.clone();
            }
            processor_run(run.workflow_id, run.run_id, previous.get("output").cloned())
        }
        "workflow.cancel" | "workflow.fail" => {
            let mut result = json!({"runId":run.run_id,"status":"canceled"});
            if kind == "workflow.fail" {
                let Some(cause) = data["prevResult"].get("error").filter(|v| !v.is_null()) else {
                    return Err(Rejected(
                        StatusCode::BAD_REQUEST,
                        "Invalid workflow failure",
                    ));
                };
                result["status"] = json!("failed");
                result["error"] = cause.clone();
            }
            result["steps"] = snapshot["context"].take();
            result["stepExecutionPath"] = snapshot["stepExecutionPath"].take();
            result
        }
        "workflow.end" => {
            let previous = &data["prevResult"];
            let Some(end_status) = previous["status"].as_str() else {
                return Err(Rejected(StatusCode::BAD_REQUEST, "Invalid workflow end"));
            };
            if !final_stream_status(end_status) {
                return Err(Rejected(StatusCode::BAD_REQUEST, "Invalid workflow end"));
            }
            let mut result = json!({"runId":run.run_id,"status":end_status});
            match end_status {
                "success" => {
                    if let Some(output) = previous.get("output") {
                        result["result"] = output.clone();
                    }
                }
                "failed" => {
                    let Some(cause) = previous.get("error").filter(|value| !value.is_null()) else {
                        return Err(Rejected(StatusCode::BAD_REQUEST, "Invalid workflow end"));
                    };
                    result["error"] = cause.clone();
                }
                _ => {}
            }
            if let Some(state) = data.get("state").filter(|value| value.is_object()) {
                snapshot["value"] = state.clone();
            }
            result["steps"] = snapshot["context"].take();
            result["stepExecutionPath"] = snapshot["stepExecutionPath"].take();
            result
        }
        "workflow.step.run" | "workflow.step.end"
            if matches!(status.as_str(), "running" | "waiting") =>
        {
            let Some([index]) = data["executionPath"].as_array().map(Vec::as_slice) else {
                return Err(Rejected(StatusCode::BAD_REQUEST, "Invalid execution path"));
            };
            let index = index
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(mismatch)?;
            let plan = super::factory_scarlett_api_workflow_resume::prepare_replay(
                "restart",
                run.workflow_id,
                run.run_id,
                true,
                &snapshot,
                None,
            )
            .map_err(StartError::Replay)?;
            let next = plan.next_step_index();
            let expected = if kind == "workflow.step.end" {
                let step = snapshot["stepExecutionPath"]
                    .get(index)
                    .and_then(Value::as_str)
                    .ok_or_else(mismatch)?;
                let saved = &snapshot["context"][step];
                if saved["status"] != "success"
                    || data["prevResult"]
                        .get("output")
                        .is_some_and(|v| v != &saved["output"])
                {
                    return Err(mismatch());
                }
                index.checked_add(1).ok_or_else(mismatch)?
            } else {
                index
            };
            if expected != next {
                return Err(mismatch());
            }
            plan.execute(now.timestamp_millis(), headers).outcome
        }
        _ => return Err(mismatch()),
    };
    persist_replay(&mut tx, run, fence, &snapshot, &result, now).await?;
    release_workflow_checkpoint_in_tx(&mut tx, fence)
        .await
        .map_err(StartError::from)?;
    tx.commit().await.map_err(StartError::from)?;
    Ok(())
}
