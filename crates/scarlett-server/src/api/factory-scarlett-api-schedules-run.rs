#![forbid(unsafe_code)]

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::Utc;
use scarlett_runtime::pg::{
    workflow_legacy_project, workflow_run_checkpoints::WorkflowRunCheckpointError,
    workflow_snapshot_compat::WorkflowRunDetailError,
};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool, postgres::PgTransaction};
use uuid::Uuid;

use super::super::factory_scarlett_api_workflows::{
    StartError, WorkflowRunStart, is_processor_workflow, persist_scheduled_processor,
};
use super::{
    RequestAuth, ScheduleRow, database_error, lock_schedule, native_json, schedule_agent,
    schedule_not_found,
};

pub(super) const SNAPSHOT_CONSTRAINT_ERROR: &str =
    "Scheduled workflow snapshot persistence was rejected by a database constraint";

#[tracing::instrument(skip_all)]
pub(super) async fn handle(
    pool: &PgPool,
    id: &str,
    headers: &HeaderMap,
    caller: Option<&RequestAuth>,
) -> Response {
    match manual(pool, id, caller).await {
        Ok(ManualRun::Accepted(body)) => native_json(StatusCode::OK, body, headers),
        Ok(ManualRun::NotFound) => schedule_not_found(headers),
        Ok(ManualRun::Rejected(rejection)) => {
            let status = match rejection {
                schedule_agent::AdmissionRejection::Saturated => StatusCode::TOO_MANY_REQUESTS,
                schedule_agent::AdmissionRejection::InvalidPrompt(_) => StatusCode::BAD_REQUEST,
            };
            native_json(status, json!({"error":rejection.message()}), headers)
        }
        Ok(ManualRun::OlderFailure(error)) => {
            native_json(StatusCode::BAD_REQUEST, json!({"error":error}), headers)
        }
        Ok(ManualRun::ProjectUnresolved) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"schedule project is unresolved; set target.projectId before running"}),
            headers,
        ),
        Err(error) => {
            tracing::error!(%error, "Could not settle manual schedule run");
            database_error(headers)
        }
    }
}

enum ManualRun {
    Accepted(Value),
    NotFound,
    Rejected(schedule_agent::AdmissionRejection),
    OlderFailure(&'static str),
    ProjectUnresolved,
}

async fn manual(pool: &PgPool, id: &str, caller: Option<&RequestAuth>) -> sqlx::Result<ManualRun> {
    let mut transaction = pool
        .begin_with(schedule_agent::BEGIN_READ_COMMITTED)
        .await?;
    let Some(mut row) = lock_schedule(&mut transaction, id).await? else {
        return Ok(ManualRun::NotFound);
    };
    if !schedule_agent::accessible(&row, caller) {
        return Ok(ManualRun::NotFound);
    }
    let actual = Utc::now();
    let scheduled_fire_at = actual.timestamp_millis();
    let claim_id = format!("manual_{}", Uuid::new_v4());
    if schedule_agent::is_native(&row) {
        sqlx::query(schedule_agent::STORE_PG_DEADLINE)
            .execute(&mut *transaction)
            .await?;
        if let Err(rejection) = schedule_agent::enqueue(
            &mut transaction,
            &row,
            &claim_id,
            scheduled_fire_at,
            "manual",
        )
        .await?
        {
            transaction.rollback().await?;
            return Ok(ManualRun::Rejected(rejection));
        }
    } else if schedule_agent::is_agent(&row) {
        let error = schedule_agent::older_failure(&row.target.0);
        transaction.rollback().await?;
        return Ok(ManualRun::OlderFailure(error));
    } else {
        let Some(project) = prepare_workflow_project(&mut transaction, &row).await? else {
            transaction.rollback().await?;
            return Ok(ManualRun::ProjectUnresolved);
        };
        row.target.0["projectId"] = Value::String(project);
        sqlx::query(schedule_agent::STORE_PG_DEADLINE)
            .execute(&mut *transaction)
            .await?;
        settle_workflow(
            &mut transaction,
            &row,
            &claim_id,
            scheduled_fire_at,
            "manual",
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(ManualRun::Accepted(
        json!({"scheduleId":id,"claimId":claim_id,"scheduledFireAt":scheduled_fire_at}),
    ))
}

pub(super) async fn record_agent_failure(
    conn: &mut PgConnection,
    row: &ScheduleRow,
    claim_id: &str,
    error: &str,
) -> sqlx::Result<()> {
    let outcome = Outcome {
        run_id: None,
        error: Some(error.to_owned()),
    };
    record_trigger(
        conn,
        row,
        claim_id,
        row.next_fire_at,
        Utc::now(),
        "schedule-fire",
        &outcome,
    )
    .await
}

struct Outcome<'a> {
    run_id: Option<&'a str>,
    error: Option<String>,
}

pub(super) async fn settle_workflow(
    conn: &mut PgTransaction<'_>,
    row: &ScheduleRow,
    claim_id: &str,
    scheduled_fire_at: i64,
    trigger_kind: &str,
) -> sqlx::Result<Option<String>> {
    let actual = Utc::now();
    let Some(project) = prepare_workflow_project(conn, row).await? else {
        let outcome = Outcome {
            run_id: None,
            error: Some("project could not be determined; schedule paused".to_owned()),
        };
        record_trigger(
            conn,
            row,
            claim_id,
            scheduled_fire_at,
            actual,
            trigger_kind,
            &outcome,
        )
        .await?;
        pause_unresolved(conn, row).await?;
        return Ok(None);
    };
    let mut resolved_target = row.target.0.clone();
    resolved_target["projectId"] = Value::String(project);
    let outcome = match native_target(&resolved_target) {
        Ok(workflow_id) => {
            settle_snapshot(
                conn,
                row,
                &resolved_target,
                claim_id,
                scheduled_fire_at,
                trigger_kind,
                workflow_id,
                actual,
            )
            .await?
        }
        Err(error) => Outcome {
            run_id: None,
            error: Some(error),
        },
    };
    record_trigger(
        conn,
        row,
        claim_id,
        scheduled_fire_at,
        actual,
        trigger_kind,
        &outcome,
    )
    .await?;
    Ok(outcome.run_id.map(str::to_owned))
}

async fn prepare_workflow_project(
    conn: &mut PgConnection,
    row: &ScheduleRow,
) -> sqlx::Result<Option<String>> {
    if let Some(project) = row
        .target
        .0
        .get("projectId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return Ok(Some(project.to_owned()));
    }
    workflow_legacy_project::install_in(conn).await?;
    let project = workflow_legacy_project::resolve(
        conn,
        row.target.0.get("threadId").and_then(Value::as_str),
        row.target.0.get("resourceId").and_then(Value::as_str),
    )
    .await?;
    let Some(project) = project else {
        return Ok(None);
    };
    sqlx::query(
        "UPDATE public.scarlett_schedules \
         SET target = jsonb_set(target, '{projectId}', to_jsonb($2), true), \
             metadata = COALESCE(metadata, '{}'::jsonb) - 'scarlettLegacyProjectError' \
         WHERE id = $1",
    )
    .bind(&row.id)
    .bind(&project)
    .execute(conn)
    .await?;
    Ok(Some(project))
}

async fn pause_unresolved(conn: &mut PgConnection, row: &ScheduleRow) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE public.scarlett_schedules SET status = 'paused', next_fire_at = next_fire_at + 60000, \
         metadata = jsonb_set(COALESCE(metadata, '{}'::jsonb), '{scarlettLegacyProjectError}', \
         to_jsonb('project could not be determined; set target.projectId before resuming'), true) \
         WHERE id = $1",
    )
    .bind(&row.id)
    .execute(conn)
    .await?;
    Ok(())
}

async fn settle_snapshot<'a>(
    conn: &mut PgTransaction<'_>,
    row: &ScheduleRow,
    target: &Value,
    claim_id: &'a str,
    scheduled_fire_at: i64,
    trigger_kind: &str,
    workflow_id: &str,
    actual: chrono::DateTime<Utc>,
) -> sqlx::Result<Outcome<'a>> {
    let start = WorkflowRunStart {
        workflow_id,
        run_id: claim_id,
        input_data: target.get("inputData").cloned(),
        initial_state: target.get("initialState").cloned(),
        request_context: target.get("requestContext").cloned(),
        resource_id: target.get("resourceId").and_then(Value::as_str),
        project_id: target.get("projectId").and_then(Value::as_str),
        schedule_trigger: Some(
            json!({"scheduleId":row.id,"scheduledFireAt":scheduled_fire_at,"triggerKind":trigger_kind}),
        ),
    };
    let mut snapshot = conn.begin().await?;
    match persist_scheduled_processor(&mut snapshot, start, actual).await {
        Ok(result) => {
            snapshot.commit().await?;
            let error = (result["status"] != "success").then(|| {
                result["error"]["message"]
                    .as_str()
                    .map_or("Scheduled workflow failed", |message| message)
                    .to_owned()
            });
            Ok(Outcome {
                run_id: Some(claim_id),
                error,
            })
        }
        Err(cause) => {
            let error = match cause {
                StartError::Database(error)
                | StartError::Checkpoint(WorkflowRunCheckpointError::Database(error))
                | StartError::Detail(WorkflowRunDetailError::Database(error)) => error,
                StartError::SnapshotBudget => {
                    snapshot.rollback().await?;
                    return Ok(Outcome {
                        run_id: None,
                        error: Some("Scheduled workflow exceeds the run read budget".to_owned()),
                    });
                }
                error => return Err(sqlx::Error::Io(std::io::Error::other(error))),
            };
            if !row_local_snapshot_violation(&error) {
                return Err(error);
            }
            snapshot.rollback().await?;
            tracing::warn!(schedule_id = %row.id, run_id = %claim_id, %error,
                "Row-local workflow checkpoint rejection isolated");
            Ok(Outcome {
                run_id: None,
                error: Some(SNAPSHOT_CONSTRAINT_ERROR.to_owned()),
            })
        }
    }
}

fn row_local_snapshot_violation(error: &sqlx::Error) -> bool {
    let sqlx::Error::Database(database) = error else {
        return false;
    };
    matches!(
        database.table(),
        Some("scarlett_workflow_runs" | "scarlett_workflow_run_entries")
    ) && matches!(database.code().as_deref(), Some("23502" | "23514"))
}

async fn record_trigger(
    conn: &mut PgConnection,
    row: &ScheduleRow,
    claim_id: &str,
    scheduled_fire_at: i64,
    actual: chrono::DateTime<Utc>,
    trigger_kind: &str,
    outcome: &Outcome<'_>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_schedule_triggers
           (id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8)"#,
    )
    .bind(claim_id)
    .bind(&row.id)
    .bind(outcome.run_id)
    .bind(scheduled_fire_at)
    .bind(actual.timestamp_millis())
    .bind(if outcome.error.is_some() { "failed" } else { "succeeded" })
    .bind(outcome.error.as_deref())
    .bind(trigger_kind)
    .execute(conn)
    .await?;
    Ok(())
}

fn native_target(target: &Value) -> Result<&str, String> {
    match target.get("type").and_then(Value::as_str) {
        Some("workflow") => match target.get("workflowId").and_then(Value::as_str) {
            Some(workflow_id) if is_processor_workflow(workflow_id) => Ok(workflow_id),
            Some(workflow_id) => Err(format!(
                "Workflow \"{workflow_id}\" has no native scheduled executor"
            )),
            None => Err("Scheduled workflow has no workflowId".to_owned()),
        },
        _ => Err("Unsupported schedule target type".to_owned()),
    }
}
