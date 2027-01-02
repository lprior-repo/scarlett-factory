use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, Utc};
use scarlett_core::workflows::engine;
use scarlett_runtime::pg::{
    workflow_run_checkpoints::{
        RunWriteFence, WorkflowRunCheckpointError, WorkflowRunCheckpointRequest,
        lock_workflow_run_checkpoint, release_workflow_checkpoint_in_tx,
        try_claim_workflow_checkpoint_in_tx, write_workflow_run_checkpoint_in_tx,
    },
    workflow_snapshot_compat::{
        WorkflowRunDetailError, WorkflowRunDetailRow, read_v2_workflow_run_detail_in_tx,
        read_v2_workflow_run_detail_project_in_tx,
    },
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::super::{workflow_resume, workflow_stream};
use super::{
    WorkflowRunStart, error, invalid_body, invalid_query, native_json, owner_conflict,
    processor_run, run_state_conflict, run_status, time_travel_body, workflow_map,
};

#[path = "workflow-dynamic-run.rs"]
pub(in crate::units) mod dynamic;
#[path = "workflow-events.rs"]
pub(super) mod events;
pub(in super::super) const NATIVE_ORIGIN: &str = "__scarlettNativeProcessor";
const MAX_EXECUTION_BODY_BYTES: usize = 1_048_576;
const BULK_RESTART_PAGE_SIZE: i64 = 256;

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
    #[error("Workflow run does not match the pinned engine and definition")]
    EnginePinnedReplay,
    #[error("Workflow run is currently owned by another executor")]
    OwnedRun,
    #[error("Workflow run cannot be started from status {0}")]
    StartState(String),
    #[error("Scheduled workflow run ID already exists")]
    ScheduleCollision,
    #[error("Workflow recovery deferred until its next durable timer")]
    RecoveryDeferred,
    #[error("Workflow recovery exceeded its execution deadline")]
    RecoveryTimeout,
    #[error(transparent)]
    Replay(workflow_resume::ReplayError),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplyMode {
    Message,
    Outcome,
    RunId,
    Stream,
}

#[derive(Clone, Copy)]
struct ReplayAction {
    route: &'static str,
    mode: ReplyMode,
}

fn replay_action(route: &str) -> Option<ReplayAction> {
    let (route, mode) = match route {
        "restart" => ("restart", ReplyMode::Message),
        "restart-async" => ("restart", ReplyMode::Outcome),
        "resume" => ("resume", ReplyMode::Message),
        "resume-async" => ("resume", ReplyMode::Outcome),
        "resume-no-wait" => ("resume", ReplyMode::RunId),
        "resume-stream" => ("resume", ReplyMode::Stream),
        "time-travel" => ("time-travel", ReplyMode::Message),
        "time-travel-async" => ("time-travel", ReplyMode::Outcome),
        "time-travel-stream" => ("time-travel", ReplyMode::Stream),
        _ => return None,
    };
    Some(ReplayAction { route, mode })
}

#[derive(Clone, Copy)]
pub(super) struct MountedRun<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) workflow_id: &'a str,
    pub(super) workflow: &'a Value,
    pub(super) run_id: &'a str,
    pub(super) project_id: Option<&'a str>,
}

#[derive(Clone, Copy)]
enum Admission {
    Existing,
    Stream,
}

pub(in super::super) async fn persist_scheduled_processor(
    tx: &mut Transaction<'_, Postgres>,
    start: WorkflowRunStart<'_>,
    timestamp: DateTime<Utc>,
) -> Result<Value, StartError> {
    let owner_id = uuid::Uuid::new_v4().to_string();
    let fence = claim_execution(tx, start.workflow_id, start.run_id, &owner_id).await?;
    if run_admission(
        &mut **tx,
        start.workflow_id,
        start.run_id,
        start.project_id,
        true,
    )
    .await?
    .is_some()
    {
        return Err(StartError::ScheduleCollision);
    }
    let workflows = workflow_map();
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
        start.project_id,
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
        .filter(|(key, _)| !key.starts_with("scarlett__") && !key.starts_with("__scarlett_"))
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
    project_id: Option<&str>,
) -> Result<WorkflowRunDetailRow, StartError> {
    let result = match project_id {
        Some(project_id) => {
            read_v2_workflow_run_detail_project_in_tx(tx, workflow_id, run_id, project_id, None)
                .await
        }
        None => read_v2_workflow_run_detail_in_tx(tx, workflow_id, run_id).await,
    };
    match result {
        Ok(Some(run)) => Ok(run),
        Ok(None) => Err(sqlx::Error::RowNotFound.into()),
        Err(WorkflowRunDetailError::Budget) => Err(StartError::SnapshotBudget),
        Err(cause) => Err(StartError::Detail(cause)),
    }
}

pub(super) async fn check_engine_pin(
    tx: &mut Transaction<'_, Postgres>,
    run: MountedRun<'_>,
    expected: Option<&str>,
) -> Result<(), StartError> {
    let Some(row) = sqlx::query(
        "SELECT header FROM public.scarlett_workflow_runs
         WHERE workflow_name = $1 AND run_id = $2
           AND ($3::text IS NULL OR project_id = $3)
         FOR NO KEY UPDATE",
    )
    .bind(run.workflow_id)
    .bind(run.run_id)
    .bind(run.project_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let header: Value = row.try_get("header")?;
    let Some(marker) = header.get("scarlettEngine") else {
        if expected.is_none()
            && super::is_processor_workflow(run.workflow_id)
            && header.get("scarlettDigest").is_none()
        {
            return Ok(());
        }
        return Err(StartError::EnginePinnedReplay);
    };
    let digest = header.get("scarlettDigest").and_then(Value::as_str);
    if marker.as_str() == Some("scarlett-v1") && expected.is_some() && digest == expected {
        return Ok(());
    }
    Err(StartError::EnginePinnedReplay)
}

async fn checkpoint_execution(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: &str,
    fence: RunWriteFence<'_>,
    resource_id: Option<&str>,
    project_id: Option<&str>,
    result: &Value,
    header: &Value,
    state: Option<&Value>,
) -> Result<(), StartError> {
    let mut steps = result["steps"]
        .as_object()
        .cloned()
        .ok_or(sqlx::Error::RowNotFound)?;
    if header.get("scarlettEngine").and_then(Value::as_str) == Some("scarlett-v1")
        && !steps.contains_key("input")
        && let Some(input) = result.get("input")
    {
        steps.insert("input".to_owned(), input.clone());
    }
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
            project_id,
            thread_id: None,
            header,
            steps: &steps,
            state: Some(state),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: Some(fence),
        },
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    checked_detail(tx, workflow_id, fence.run_id, project_id).await?;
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
    project_id: Option<&str>,
    locked: bool,
) -> sqlx::Result<Option<(String, bool)>> {
    macro_rules! admission_sql {
        ($suffix:literal) => {
            concat!(
                "SELECT status, COALESCE(header->($3::text) = 'true'::jsonb, false) ",
                "FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
                " AND ($4::text IS NULL OR project_id = $4)",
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
        .bind(project_id)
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

pub(super) async fn persist_prepared_run(
    run: MountedRun<'_>,
    resource_id: Option<&str>,
) -> Result<(), StartError> {
    let digest = (!super::is_processor_workflow(run.workflow_id))
        .then(|| engine::fingerprint(run.workflow))
        .transpose()
        .map_err(StartError::StartState)?;
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, None).await?;
    check_engine_pin(&mut tx, run, digest.as_deref()).await?;
    if run_admission(&mut *tx, run.workflow_id, run.run_id, run.project_id, true)
        .await?
        .is_none()
    {
        let owner_id = uuid::Uuid::new_v4().to_string();
        let fence = claim_execution(&mut tx, run.workflow_id, run.run_id, &owner_id).await?;
        let pending =
            json!({"runId": run.run_id, "status":"pending", "steps":{}, "stepExecutionPath":[]});
        let mut header = execution_header(&pending, None, run.workflow, Utc::now());
        if let Some(digest) = digest {
            header["scarlettEngine"] = json!("scarlett-v1");
            header["scarlettDigest"] = Value::String(digest);
        }
        checkpoint_execution(
            &mut tx,
            run.workflow_id,
            fence,
            resource_id,
            run.project_id,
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
    check_engine_pin(&mut tx, run, None).await?;
    let row = run_admission(&mut *tx, run.workflow_id, run.run_id, run.project_id, true).await?;
    match (admission, &row) {
        (Admission::Existing, None) => return Ok(None),
        (Admission::Stream, Some((status, _))) if final_stream_status(status) => {
            return Err(StartError::Finished(status.clone()));
        }
        (_, Some((_, false))) => return Err(StartError::ForeignRun),
        (_, Some((status, true))) if status != "pending" => {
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
        run.project_id,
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
        StartError::EnginePinnedReplay => error(
            StatusCode::CONFLICT,
            "Workflow run does not match the pinned engine and definition",
            headers,
        ),
        StartError::RecoveryTimeout => error(
            StatusCode::GATEWAY_TIMEOUT,
            "Workflow recovery exceeded its execution deadline",
            headers,
        ),
        StartError::Replay(cause) => {
            use workflow_resume::ReplayError;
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

fn engine_pinned_replay(snapshot: &Value) -> bool {
    snapshot.get("scarlettEngine").and_then(Value::as_str) == Some("scarlett-v1")
}

pub(super) async fn handle_stream(
    run: MountedRun<'_>,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    if run.run_id.is_empty() {
        return invalid_query("runId", "Run ID must not be empty", headers);
    }
    let Some(project_id) = run.project_id else {
        return error(
            StatusCode::BAD_REQUEST,
            "Select a project with X-Scarlett-Project.",
            headers,
        );
    };
    {
        match run_status(run.pool, run.workflow_id, run.run_id, project_id).await
        {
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
    let older_data = request.uri().path().ends_with("/stream-legacy");
    let body = match workflow_execution_body(request, headers, false).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let admission = Admission::Stream;
    match start_workflow_run(run, &body, admission).await {
        Ok(Some(result)) => workflow_stream::respond_run(
            run.workflow_id,
            run.run_id,
            &result,
            older_data,
            headers,
        ),
        Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(StartError::Finished(status)) => finished_stream(run.run_id, &status, headers),
        Err(cause) => checkpoint_failure(cause, "Error streaming workflow run", headers),
    }
}

async fn replay_conflict(
    action: ReplayAction,
    run: MountedRun<'_>,
    tx: &mut Transaction<'_, Postgres>,
    response: Response,
    headers: &HeaderMap,
) -> Result<Response, StartError> {
    if !response.status().is_success() {
        return Ok(response);
    }
    Ok(match action.mode {
        ReplyMode::Outcome => {
            let snapshot = checked_detail(tx, run.workflow_id, run.run_id, run.project_id)
                .await?
                .snapshot;
            native_json(StatusCode::OK, snapshot, headers)
        }
        ReplyMode::RunId => native_json(StatusCode::OK, json!({"runId":run.run_id}), headers),
        _ => response,
    })
}

fn replay_reply(
    action: ReplayAction,
    run: &MountedRun<'_>,
    start: usize,
    prepared: workflow_resume::PreparedReplay,
    headers: &HeaderMap,
) -> Response {
    match action.mode {
        ReplyMode::Message => prepared.wire,
        ReplyMode::Outcome => native_json(StatusCode::OK, prepared.outcome, headers),
        ReplyMode::RunId => native_json(StatusCode::OK, json!({"runId":run.run_id}), headers),
        ReplyMode::Stream => match action.route {
            "time-travel" => workflow_stream::respond_suffix(
                run.workflow_id,
                run.run_id,
                &prepared.outcome,
                start,
                headers,
            ),
            _ => workflow_stream::respond_run(
                run.workflow_id,
                run.run_id,
                &prepared.outcome,
                true,
                headers,
            ),
        },
    }
}

async fn replay_execution(
    run: MountedRun<'_>,
    route: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Result<Response, StartError> {
    use workflow_resume::{ReplayError, prepare_replay};
    let action = replay_action(route).ok_or(StartError::Replay(ReplayError::UnknownRoute))?;
    let route = action.route;
    let mut tx = begin_execution(run.pool).await?;
    let Some((status, native)) =
        run_admission(&mut *tx, run.workflow_id, run.run_id, run.project_id, false).await?
    else {
        return Ok(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        ));
    };
    if let Some(response) = run_state_conflict(route, Some(&status), headers) {
        return Ok(replay_conflict(action, run, &mut tx, response, headers).await?);
    }
    let first = checked_detail(&mut tx, run.workflow_id, run.run_id, run.project_id)
        .await?
        .snapshot;
    if first["status"].as_str() != Some(&status) {
        return Err(StartError::Replay(ReplayError::WrongState));
    }
    check_engine_pin(&mut tx, run, None).await?;
    if engine_pinned_replay(&first) {
        return Err(StartError::EnginePinnedReplay);
    }
    prepare_replay(route, run.workflow_id, run.run_id, native, &first, body)
        .map_err(StartError::Replay)?;
    let prior = (route == "time-travel").then_some(first);
    let owner_id = uuid::Uuid::new_v4().to_string();
    let fence = claim_execution(&mut tx, run.workflow_id, run.run_id, &owner_id).await?;
    let Some((status, native)) =
        run_admission(&mut *tx, run.workflow_id, run.run_id, run.project_id, true).await?
    else {
        return Ok(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        ));
    };
    if let Some(response) = run_state_conflict(route, Some(&status), headers) {
        return Ok(replay_conflict(action, run, &mut tx, response, headers).await?);
    }
    let snapshot = checked_detail(&mut tx, run.workflow_id, run.run_id, run.project_id)
        .await?
        .snapshot;
    if prior.is_some_and(|prior| prior != snapshot) {
        return Ok(native_json(
            StatusCode::CONFLICT,
            json!({
                "code":"WORKFLOW_TIME_TRAVEL_ALREADY_CLAIMED",
                "error":"Workflow run changed before time travel could settle; re-read the run and try again"
            }),
            headers,
        ));
    }
    if snapshot["status"].as_str() != Some(&status) {
        return Err(StartError::Replay(ReplayError::WrongState));
    }
    check_engine_pin(&mut tx, run, None).await?;
    if engine_pinned_replay(&snapshot) {
        return Err(StartError::EnginePinnedReplay);
    }
    let plan = prepare_replay(route, run.workflow_id, run.run_id, native, &snapshot, body)
        .map_err(StartError::Replay)?;
    let now = Utc::now();
    let start = plan.next_step_index();
    let mut prepared = plan.execute(now.timestamp_millis(), headers);
    let destination = (route == "time-travel").then(|| uuid::Uuid::new_v4().to_string());
    let mut target = run;
    let mut snapshot = snapshot;
    if let Some(id) = destination.as_deref() {
        target.run_id = id;
        snapshot["scarlettPerStep"] = json!(body.is_some_and(|body| body["perStep"] == true));
        prepared.outcome["runId"] = json!(id);
        prepared.wire = native_json(StatusCode::OK, json!({
            "message":"Workflow run time travel started", "runId":id,
        }), headers);
        for (option, field) in [("initialState", "value"), ("requestContext", "requestContext")] {
            if let Some(value) = body.and_then(|body| body.get(option)) {
                snapshot[field] = value.clone();
            }
        }
        let child = claim_execution(&mut tx, run.workflow_id, id, &owner_id).await?;
        persist_replay(&mut tx, target, child, &snapshot, &prepared.outcome, now).await?;
        release_workflow_checkpoint_in_tx(&mut tx, child).await?;
    } else {
        persist_replay(&mut tx, run, fence, &snapshot, &prepared.outcome, now).await?;
    }
    release_workflow_checkpoint_in_tx(&mut tx, fence).await?;
    tx.commit().await?;
    Ok(replay_reply(action, &target, start, prepared, headers))
}

#[cfg(test)]
mod engine_pinned_replay_tests {
    use super::*;

    #[test]
    fn processor_snapshot_has_no_dynamic_engine_pin() {
        assert!(!engine_pinned_replay(&json!({"status": "running"})));
    }

    #[test]
    fn pinned_run_cannot_be_replayed_as_a_processor() {
        assert!(engine_pinned_replay(
            &json!({"scarlettEngine": "scarlett-v1"})
        ));
    }
}

pub(super) async fn bulk_restart_sweep(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    project_id: &str,
) -> Result<(), sqlx::Error> {
    let Some(last) = sqlx::query_scalar::<_, Option<String>>(
        "SELECT max(run_id) FROM public.scarlett_workflow_runs
         WHERE workflow_name = $1 AND status IN ('running','waiting') AND project_id = $2",
    )
    .bind(workflow_id)
    .bind(project_id)
    .fetch_one(pool)
    .await?
    else {
        return Ok(());
    };
    let headers = HeaderMap::new();
    let mut after: Option<String> = None;
    let mut restarted = 0_usize;
    let mut skipped = 0_usize;
    loop {
        let mut run_ids = sqlx::query_as::<_, (String, String)>(
            "SELECT run_id, project_id FROM public.scarlett_workflow_runs
             WHERE workflow_name = $1 AND status IN ('running','waiting')
               AND project_id = $5
               AND ($2::text IS NULL OR run_id > $2) AND run_id <= $3
             ORDER BY run_id LIMIT $4",
        )
        .bind(workflow_id)
        .bind(after.as_deref())
        .bind(&last)
        .bind(BULK_RESTART_PAGE_SIZE)
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        let Some(end) = run_ids.last().map(|(run_id, _)| run_id.clone()) else {
            break;
        };
        for (run_id, project_id) in &run_ids {
            let run = MountedRun {
                pool,
                workflow_id,
                workflow,
                run_id,
                project_id: Some(project_id),
            };
            match replay_execution(run, "restart", None, &headers).await {
                Ok(response) if response.status().is_success() => restarted += 1,
                Ok(_) => skipped += 1,
                Err(cause) => {
                    tracing::warn!(%cause, workflow_id, %run_id, "Skipped workflow run during bulk restart");
                    skipped += 1;
                }
            }
        }
        if end == last {
            break;
        }
        after = run_ids.pop().map(|(run_id, _)| run_id);
    }
    tracing::info!(
        workflow_id,
        restarted,
        skipped,
        "Bulk restart sweep finished"
    );
    Ok(())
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
    if snapshot["scarlettPerStep"] == true {
        header["scarlettPerStep"] = Value::Bool(true);
    }
    if let Some(trigger) = snapshot.get("scheduleTrigger") {
        header["scheduleTrigger"] = trigger.clone();
    }
    checkpoint_execution(
        tx,
        run.workflow_id,
        fence,
        None,
        run.project_id,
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
    let body = match replay_action(route).map(|action| action.route) {
        Some("time-travel") => match time_travel_body(&bytes, is_json, headers) {
            Ok(body) => Some(body),
            Err(response) => return response,
        },
        Some("resume" | "restart") if !bytes.is_empty() => {
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(body) if body.is_object() => Some(body),
                _ => return invalid_body("root", "Invalid input", headers),
            }
        }
        _ => None,
    };
    match replay_execution(run, route, body.as_ref(), headers).await {
        Ok(response) => response,
        Err(StartError::Replay(workflow_resume::ReplayError::InvalidStep)) => {
            let step = body.as_ref().and_then(|body| body.get("step"));
            error(StatusCode::BAD_REQUEST, &format!("Invalid workflow step: {}", step.map_or(&Value::Null, |step| step)), headers)
        }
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

pub(super) async fn handle_start_async(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    run_id: Option<&str>,
    project_id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let generated;
    let run_id = match run_id.filter(|run_id| !run_id.is_empty()) {
        Some(run_id) => run_id,
        None => {
            generated = uuid::Uuid::new_v4().to_string();
            &generated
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
        project_id: Some(project_id),
    };
    if let Err(cause) =
        persist_prepared_run(run, body.get("resourceId").and_then(Value::as_str)).await
    {
        return checkpoint_failure(cause, "Error starting async workflow", headers);
    }
    match start_workflow_run(run, &body, Admission::Existing).await {
        Ok(Some(result)) => native_json(StatusCode::OK, result, headers),
        Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(cause) => checkpoint_failure(cause, "Error starting async workflow", headers),
    }
}
pub(super) async fn handle_start(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    run_id: Option<&str>,
    project_id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let run_id = match run_id.filter(|run_id| !run_id.is_empty()) {
        Some(run_id) => run_id,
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
        project_id: Some(project_id),
    };
    let admission = Admission::Existing;
    match start_workflow_run(run, &body, admission).await {
        Ok(Some(_)) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run started"}),
            headers,
        ),

        Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(cause) => checkpoint_failure(cause, "Error starting workflow run", headers),
    }
}
