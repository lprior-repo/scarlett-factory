use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, Utc};
use scarlett_runtime::pg::{
    workflow_run_checkpoints::{
        RunWriteFence, WorkflowRunCheckpointError, WorkflowRunCheckpointRequest,
        lock_workflow_run_checkpoint, release_workflow_checkpoint_in_tx,
        try_claim_workflow_checkpoint_in_tx, write_workflow_run_checkpoint_in_tx,
    },
    workflow_snapshot_compat::{
        WorkflowRunDetailError, WorkflowRunDetailRow, read_v2_workflow_run_detail_in_tx,
    },
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::super::{factory_mastra_api_workflow_resume, factory_mastra_api_workflow_stream};
use super::{
    WorkflowRunStart, error, invalid_body, invalid_query, native_json, owner_conflict,
    processor_run, run_state_conflict, run_status, time_travel_body, workflow_map,
};

#[path = "factory-workflow-dynamic-run.rs"]
pub(in crate::units) mod dynamic;
#[path = "factory-mastra-api-workflow-events.rs"]
pub(super) mod events;
pub(in super::super) const NATIVE_ORIGIN: &str = "__scarlettNativeProcessor";
const MAX_EXECUTION_BODY_BYTES: usize = 1_048_576;
pub(super) const BULK_RESTART_BATCH_SIZE: i64 = 256;

#[derive(Debug, thiserror::Error)]
pub(in super::super) enum StartError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Checkpoint(#[from] WorkflowRunCheckpointError),
    #[error(transparent)]
    Detail(WorkflowRunDetailError),
    #[error("Workflow snapshot exceeds the run read budget")]
    SnapshotBudget,
    #[error("Workflow run already finished with status {0}")]
    Finished(String),
    #[error("Native workflow start does not support journal-backed runs")]
    ForeignRun,
    #[error("Workflow run is currently owned by another executor")]
    OwnedRun,
    #[error("Workflow run cannot be started from status {0}")]
    StartState(String),
    #[error("Scheduled workflow run ID already exists")]
    ScheduleCollision,
    #[error(transparent)]
    Replay(factory_mastra_api_workflow_resume::ReplayError),
}

#[derive(Clone, Copy)]
pub(super) struct MountedRun<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) workflow_id: &'a str,
    pub(super) workflow: &'a Value,
    pub(super) run_id: &'a str,
}

#[derive(Clone, Copy)]
enum Admission {
    Existing,
    StartOrCreate,
    Stream,
    LegacyStream,
}

pub(in super::super) async fn persist_scheduled_processor(
    tx: &mut Transaction<'_, Postgres>,
    start: WorkflowRunStart<'_>,
    timestamp: DateTime<Utc>,
) -> Result<Value, StartError> {
    let owner_id = uuid::Uuid::new_v4().to_string();
    let fence = claim_execution(tx, start.workflow_id, start.run_id, &owner_id).await?;
    if run_admission(&mut **tx, start.workflow_id, start.run_id, true)
        .await?
        .is_some()
    {
        return Err(StartError::ScheduleCollision);
    }
    let workflows = workflow_map().map_err(|cause| sqlx::Error::Decode(Box::new(cause)))?;
    let workflow = workflows
        .get(start.workflow_id)
        .ok_or(sqlx::Error::RowNotFound)?;
    let result = processor_run(start.workflow_id, start.run_id, start.input_data);
    let mut header = execution_header(&result, start.request_context.as_ref(), workflow, timestamp);
    if let Some(trigger) = start.schedule_trigger {
        header["scheduleTrigger"] = trigger;
    }
    checkpoint_execution(
        tx,
        start.workflow_id,
        fence,
        start.resource_id,
        &result,
        &header,
        start.initial_state.as_ref(),
    )
    .await?;
    release_workflow_checkpoint_in_tx(tx, fence).await?;
    Ok(result)
}

fn execution_header(
    result: &Value,
    request_context: Option<&Value>,
    workflow: &Value,
    timestamp: DateTime<Utc>,
) -> Value {
    let request_context = request_context
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|context| context.iter())
        .filter(|(key, _)| !key.starts_with("mastra__") && !key.starts_with("__mastra_"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Map<_, _>>();
    let last_step = result["stepExecutionPath"]
        .as_array()
        .and_then(|path| path.len().checked_sub(1));
    let mut header = json!({
        "runId": result["runId"],
        "status": result["status"],
        "timestamp": timestamp.timestamp_millis(),
        "requestContext": request_context,
        "stepExecutionPath": result["stepExecutionPath"],
        "activePaths": last_step.into_iter().collect::<Vec<_>>(),
        "activeStepsPath": {},
        "serializedStepGraph": workflow.get("stepGraph").or_else(|| workflow.get("graph")),
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {},
    });
    header[NATIVE_ORIGIN] = Value::Bool(true);
    for key in ["result", "error"] {
        if let Some(value) = result.get(key) {
            header[key] = value.clone();
        }
    }
    header
}

async fn checked_detail(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: &str,
    run_id: &str,
) -> Result<WorkflowRunDetailRow, StartError> {
    match read_v2_workflow_run_detail_in_tx(tx, workflow_id, run_id).await {
        Ok(Some(run)) => Ok(run),
        Ok(None) => Err(sqlx::Error::RowNotFound.into()),
        Err(WorkflowRunDetailError::Budget) => Err(StartError::SnapshotBudget),
        Err(cause) => Err(StartError::Detail(cause)),
    }
}

async fn checkpoint_execution(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: &str,
    fence: RunWriteFence<'_>,
    resource_id: Option<&str>,
    result: &Value,
    header: &Value,
    state: Option<&Value>,
) -> Result<(), StartError> {
    let steps = result["steps"]
        .as_object()
        .ok_or(sqlx::Error::RowNotFound)?;
    let empty_state = Value::Object(Map::new());
    let state = match state {
        Some(state) if !state.is_null() => state,
        _ => &empty_state,
    };
    write_workflow_run_checkpoint_in_tx(
        tx,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow_id,
            run_id: fence.run_id,
            resource_id,
            thread_id: None,
            header,
            steps,
            state: Some(state),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: Some(fence),
        },
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    checked_detail(tx, workflow_id, fence.run_id).await?;
    Ok(())
}

async fn begin_execution(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn claim_execution<'a>(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: &str,
    run_id: &'a str,
    owner_id: &'a str,
) -> Result<RunWriteFence<'a>, StartError> {
    let generation = try_claim_workflow_checkpoint_in_tx(tx, run_id, owner_id)
        .await?
        .ok_or(StartError::OwnedRun)?;
    let fence = RunWriteFence {
        run_id,
        generation,
        owner_id,
    };
    lock_workflow_run_checkpoint(tx, workflow_id, run_id, Some(fence)).await?;
    Ok(fence)
}

async fn run_admission<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    workflow_id: &str,
    run_id: &str,
    locked: bool,
) -> sqlx::Result<Option<(String, bool)>> {
    macro_rules! admission_sql {
        ($suffix:literal) => {
            concat!(
                "SELECT status, COALESCE(header->($3::text) = 'true'::jsonb, false) ",
                "FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
                $suffix,
            )
        };
    }
    let sql = if locked {
        admission_sql!(" FOR NO KEY UPDATE")
    } else {
        admission_sql!("")
    };
    sqlx::query_as(sql)
        .bind(workflow_id)
        .bind(run_id)
        .bind(NATIVE_ORIGIN)
        .fetch_optional(executor)
        .await
}

fn final_stream_status(status: &str) -> bool {
    matches!(
        status,
        "success" | "failed" | "canceled" | "tripwire" | "bailed" | "skipped"
    )
}

fn finish_processor(run: MountedRun<'_>, body: &Value) -> Value {
    processor_run(run.workflow_id, run.run_id, body.get("inputData").cloned())
}

pub(super) async fn persist_prepared_run(run: MountedRun<'_>) -> Result<(), StartError> {
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, None).await?;
    if run_admission(&mut *tx, run.workflow_id, run.run_id, true)
        .await?
        .is_none()
    {
        let owner_id = uuid::Uuid::new_v4().to_string();
        let fence = claim_execution(&mut tx, run.workflow_id, run.run_id, &owner_id).await?;
        let pending =
            json!({"runId": run.run_id, "status":"pending", "steps":{}, "stepExecutionPath":[]});
        let header = execution_header(&pending, None, run.workflow, Utc::now());
        checkpoint_execution(
            &mut tx,
            run.workflow_id,
            fence,
            None,
            &pending,
            &header,
            None,
        )
        .await?;
        release_workflow_checkpoint_in_tx(&mut tx, fence).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn start_workflow_run(
    run: MountedRun<'_>,
    body: &Value,
    admission: Admission,
) -> Result<Option<Value>, StartError> {
    let mut tx = begin_execution(run.pool).await?;
    let owner_id = uuid::Uuid::new_v4().to_string();
    let fence = claim_execution(&mut tx, run.workflow_id, run.run_id, &owner_id).await?;
    let row = run_admission(&mut *tx, run.workflow_id, run.run_id, true).await?;
    match (admission, &row) {
        (Admission::Existing, None) => return Ok(None),
        (Admission::Stream, Some((status, _))) if final_stream_status(status) => {
            return Err(StartError::Finished(status.clone()));
        }
        (Admission::LegacyStream, Some((status, _))) if final_stream_status(status) => {
            let snapshot = checked_detail(&mut tx, run.workflow_id, run.run_id)
                .await?
                .snapshot;
            return Ok(Some(stream_projection(snapshot)));
        }
        (_, Some((_, false))) => return Err(StartError::ForeignRun),
        (_, Some((status, true))) if status != "pending" && !final_stream_status(status) => {
            return Err(StartError::StartState(status.clone()));
        }
        _ => {}
    }
    let result = finish_processor(run, body);
    let resource_id = match admission {
        Admission::Existing => None,
        _ => body["resourceId"].as_str(),
    };
    let header = execution_header(
        &result,
        body.get("requestContext"),
        run.workflow,
        Utc::now(),
    );
    checkpoint_execution(
        &mut tx,
        run.workflow_id,
        fence,
        resource_id,
        &result,
        &header,
        body.get("initialState"),
    )
    .await?;
    release_workflow_checkpoint_in_tx(&mut tx, fence).await?;
    tx.commit().await?;
    Ok(Some(result))
}

fn checkpoint_failure(cause: StartError, message: &str, headers: &HeaderMap) -> Response {
    match cause {
        StartError::SnapshotBudget => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Workflow snapshot exceeds the run read budget",
            headers,
        ),
        StartError::OwnedRun => owner_conflict(headers),
        StartError::StartState(status) => error(
            StatusCode::CONFLICT,
            &format!("Workflow run cannot be started from status {status}"),
            headers,
        ),
        StartError::ForeignRun => error(
            StatusCode::CONFLICT,
            "Native workflow start does not support journal-backed runs",
            headers,
        ),
        StartError::Replay(cause) => {
            use factory_mastra_api_workflow_resume::ReplayError;
            let status = match cause {
                ReplayError::InvalidStep | ReplayError::UnsupportedOptions => {
                    StatusCode::BAD_REQUEST
                }
                ReplayError::UnknownRoute => StatusCode::NOT_FOUND,
                _ => StatusCode::CONFLICT,
            };
            error(status, &cause.to_string(), headers)
        }
        cause => {
            tracing::warn!(%cause, "Could not persist workflow execution");
            error(StatusCode::INTERNAL_SERVER_ERROR, message, headers)
        }
    }
}

fn finished_stream(run_id: &str, status: &str, headers: &HeaderMap) -> Response {
    error(
        StatusCode::CONFLICT,
        &format!(
            "Workflow run {run_id} already finished with status \"{status}\". Use /observe to read its stream back, or stream a new runId."
        ),
        headers,
    )
}

pub(super) async fn handle_stream(
    run: MountedRun<'_>,
    legacy: bool,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    if run.run_id.is_empty() {
        return invalid_query("runId", "Run ID must not be empty", headers);
    }
    if !legacy {
        match run_status(run.pool, run.workflow_id, run.run_id).await {
            Ok(Some(status)) if final_stream_status(&status) => {
                return finished_stream(run.run_id, &status, headers);
            }
            Ok(_) => {}
            Err(cause) => {
                tracing::warn!(%cause, "Could not read workflow status");
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error getting workflow run",
                    headers,
                );
            }
        }
    }
    let body = match workflow_execution_body(request, headers, false).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let admission = if legacy {
        Admission::LegacyStream
    } else {
        Admission::Stream
    };
    match start_workflow_run(run, &body, admission).await {
        Ok(Some(result)) => factory_mastra_api_workflow_stream::respond_run(
            run.workflow_id,
            run.run_id,
            &result,
            legacy,
            headers,
        ),
        Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(StartError::Finished(status)) => finished_stream(run.run_id, &status, headers),
        Err(cause) => checkpoint_failure(cause, "Error streaming workflow run", headers),
    }
}

fn stream_projection(mut snapshot: Value) -> Value {
    if let Some(snapshot) = snapshot.as_object_mut()
        && let Some(steps) = snapshot.remove("context")
    {
        snapshot.insert("steps".to_owned(), steps);
    }
    snapshot
}

async fn replay_execution(
    run: MountedRun<'_>,
    route: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Result<Response, StartError> {
    use factory_mastra_api_workflow_resume::{ReplayError, prepare_replay};
    let mut tx = begin_execution(run.pool).await?;
    let Some((status, native)) =
        run_admission(&mut *tx, run.workflow_id, run.run_id, false).await?
    else {
        return Ok(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        ));
    };
    if let Some(response) = run_state_conflict(route, Some(&status), headers) {
        return Ok(response);
    }
    let first = checked_detail(&mut tx, run.workflow_id, run.run_id)
        .await?
        .snapshot;
    if first["status"].as_str() != Some(&status) {
        return Err(StartError::Replay(ReplayError::WrongState));
    }
    let plan = prepare_replay(route, run.workflow_id, run.run_id, native, &first, body)
        .map_err(StartError::Replay)?;
    if !plan.requires_checkpoint() {
        return Ok(plan
            .execute(Utc::now().timestamp_millis(), headers)
            .into_response(headers));
    }
    drop(first);
    let owner_id = uuid::Uuid::new_v4().to_string();
    let fence = claim_execution(&mut tx, run.workflow_id, run.run_id, &owner_id).await?;
    let Some((status, native)) = run_admission(&mut *tx, run.workflow_id, run.run_id, true).await?
    else {
        return Ok(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        ));
    };
    if let Some(response) = run_state_conflict(route, Some(&status), headers) {
        return Ok(response);
    }
    let snapshot = checked_detail(&mut tx, run.workflow_id, run.run_id)
        .await?
        .snapshot;
    if snapshot["status"].as_str() != Some(&status) {
        return Err(StartError::Replay(ReplayError::WrongState));
    }
    let plan = prepare_replay(route, run.workflow_id, run.run_id, native, &snapshot, body)
        .map_err(StartError::Replay)?;
    let now = Utc::now();
    let prepared = plan.execute(now.timestamp_millis(), headers);
    if let Some(outcome) = prepared.outcome() {
        persist_replay(&mut tx, run, fence, &snapshot, outcome, now).await?;
        release_workflow_checkpoint_in_tx(&mut tx, fence).await?;
        tx.commit().await?;
    }
    Ok(prepared.into_response(headers))
}

pub(super) async fn bulk_restart_sweep(pool: &PgPool, workflow_id: &str, workflow: &Value) {
    // A fixed high-water mark bounds the sweep to the active set as it stood when it began:
    // runs created with later ids while it runs belong to the next sweep instead of extending this one.
    let watermark = match sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(run_id) FROM public.mastra_workflow_runs \
         WHERE workflow_name = $1 AND status IN ('running','waiting')",
    )
    .bind(workflow_id)
    .fetch_one(pool)
    .await
    {
        Ok(watermark) => watermark,
        Err(cause) => {
            tracing::warn!(%cause, workflow_id, "Could not list active workflow runs for bulk restart");
            return;
        }
    };
    let Some(watermark) = watermark else {
        tracing::info!(
            workflow_id,
            restarted = 0,
            skipped = 0,
            "Bulk restart sweep finished"
        );
        return;
    };
    let headers = HeaderMap::new();
    let mut restarted = 0_usize;
    let mut skipped = 0_usize;
    let mut cursor = String::new();
    loop {
        let run_ids = match sqlx::query_scalar::<_, String>(
            "SELECT run_id FROM public.mastra_workflow_runs \
             WHERE workflow_name = $1 AND status IN ('running','waiting') AND run_id > $2 AND run_id <= $3 \
             ORDER BY run_id LIMIT $4",
        )
        .bind(workflow_id)
        .bind(&cursor)
        .bind(&watermark)
        .bind(BULK_RESTART_BATCH_SIZE)
        .fetch_all(pool)
        .await
        {
            Ok(run_ids) => run_ids,
            Err(cause) => {
                tracing::warn!(%cause, workflow_id, "Could not list active workflow runs for bulk restart");
                return;
            }
        };
        let Some(last) = run_ids.last() else { break };
        // Keyset, not OFFSET: restarted rows leave the active set mid-sweep, so an offset would skip rows.
        // The cursor advances past skipped runs too; a lease-held run must not hide the eligible ones after it.
        // Termination needs no visit cap: the cursor strictly increases over the unique (workflow_name, run_id)
        // key and pages cannot pass the watermark, so the finite key range below it is exhausted.
        cursor = last.clone();
        for run_id in &run_ids {
            let run = MountedRun {
                pool,
                workflow_id,
                workflow,
                run_id,
            };
            match replay_execution(run, "restart", None, &headers).await {
                Ok(_) => restarted += 1,
                Err(cause) => {
                    tracing::warn!(%cause, workflow_id, %run_id, "Skipped workflow run during bulk restart");
                    skipped += 1;
                }
            }
        }
        if run_ids.len() < BULK_RESTART_BATCH_SIZE as usize {
            break;
        }
    }
    tracing::info!(
        workflow_id,
        restarted,
        skipped,
        "Bulk restart sweep finished"
    );
}

async fn persist_replay(
    tx: &mut Transaction<'_, Postgres>,
    run: MountedRun<'_>,
    fence: RunWriteFence<'_>,
    snapshot: &Value,
    result: &Value,
    now: DateTime<Utc>,
) -> Result<(), StartError> {
    let mut header = execution_header(result, snapshot.get("requestContext"), run.workflow, now);
    if let Some(trigger) = snapshot.get("scheduleTrigger") {
        header["scheduleTrigger"] = trigger.clone();
    }
    checkpoint_execution(
        tx,
        run.workflow_id,
        fence,
        None,
        result,
        &header,
        snapshot.get("value"),
    )
    .await
}

pub(super) async fn handle_replay(
    run: MountedRun<'_>,
    route: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let bytes = match to_bytes(request.into_body(), MAX_EXECUTION_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return invalid_body("root", "Invalid input", headers),
    };
    let body = match route {
        "time-travel" | "time-travel-async" | "time-travel-stream" => {
            match time_travel_body(&bytes, is_json, headers) {
                Ok(body) => Some(body),
                Err(response) => return response,
            }
        }
        "resume" | "resume-no-wait" | "resume-async" | "resume-stream" | "restart"
        | "restart-async"
            if !bytes.is_empty() =>
        {
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(body) if body.is_object() => Some(body),
                _ => return invalid_body("root", "Invalid input", headers),
            }
        }
        _ => None,
    };
    match replay_execution(run, route, body.as_ref(), headers).await {
        Ok(response) => response,
        Err(cause) => checkpoint_failure(cause, "Error executing workflow run", headers),
    }
}

async fn workflow_execution_body(
    request: Request,
    headers: &HeaderMap,
    allow_empty: bool,
) -> Result<Value, Response> {
    let bytes = match to_bytes(request.into_body(), MAX_EXECUTION_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return Err(error(StatusCode::BAD_REQUEST, "Invalid body", headers)),
    };
    if allow_empty && bytes.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(body) if body.is_object() => Ok(body),
        _ => Err(invalid_body("root", "Invalid input", headers)),
    }
}

pub(super) async fn handle_start(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    run_id: Option<&str>,
    existing_only: bool,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let generated;
    let run_id = match run_id.filter(|run_id| !run_id.is_empty()) {
        Some(run_id) => run_id,
        None if !existing_only => {
            generated = uuid::Uuid::new_v4().to_string();
            &generated
        }
        None => {
            return invalid_query(
                "runId",
                "Invalid input: expected string, received undefined",
                headers,
            );
        }
    };
    let body = match workflow_execution_body(request, headers, true).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let run = MountedRun {
        pool,
        workflow_id,
        workflow,
        run_id,
    };
    let admission = if existing_only {
        Admission::Existing
    } else {
        Admission::StartOrCreate
    };
    match start_workflow_run(run, &body, admission).await {
        Ok(Some(_)) if existing_only => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run started"}),
            headers,
        ),
        Ok(Some(result)) => native_json(StatusCode::OK, result, headers),
        Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(cause) => checkpoint_failure(cause, "Error starting workflow run", headers),
    }
}
