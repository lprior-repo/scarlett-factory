use super::{
    MountedRun, StartError, begin_execution, checkpoint_execution, checkpoint_failure, error,
    execution_header, invalid_query, owner_conflict, run_admission, workflow_execution_body,
};
use crate::units::{
    ProjectReads, json_schema::matches_schema, workflow_stream,
    workflow_live_catalog, native_json, contract::agent_api::stored_scope::StoredScope,
};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::Utc;
use futures_util::future::BoxFuture;
use scarlett_core::workflows::engine;
use scarlett_runtime::{
    pg::{
        workflow_execution_lease::{
            LeasedWorkflowRun, WorkflowLeaseRequest, with_cancelable_workflow_run_lease,
        },
        workflow_run_checkpoints::{RunWriteFence, lock_workflow_run_checkpoint},
    },
    workflow::journal,
};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::BTreeMap;
use std::time::Duration;
#[path = "workflow-dynamic-run/durable_timer.rs"]
mod durable_timer;
#[path = "workflow-dynamic-run/graph.rs"]
mod graph;
#[path = "workflow-dynamic-run/native.rs"]
mod native;
#[cfg(test)]
#[path = "workflow-dynamic-run/native_tests.rs"]
mod native_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/agent_step_tests.rs"]
mod agent_step_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/agent_tool_flow_tests.rs"]
mod agent_tool_flow_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/classifier_node_tests.rs"]
mod classifier_node_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/step_schema_tests.rs"]
mod step_schema_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/persistence_tests.rs"]
mod persistence_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/concurrency_tests.rs"]
mod concurrency_tests;
#[path = "workflow-dynamic-run/recovery.rs"]
pub(in crate::units) mod recovery;
#[cfg(test)]
#[path = "workflow-dynamic-run/recovery_tests.rs"]
mod recovery_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/composite_tests.rs"]
mod composite_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/loop_limit_tests.rs"]
mod loop_limit_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/step_recovery_tests.rs"]
mod step_recovery_tests;
#[cfg(test)]
#[path = "workflow-dynamic-run/effect_recovery_tests.rs"]
mod effect_recovery_tests;
#[path = "workflow-dynamic-run/remote.rs"]
pub(in crate::units::workflows) mod remote;
#[path = "workflow-dynamic-run/restart.rs"]
pub(in crate::units::workflows) mod restart;
#[cfg(test)]
#[path = "workflow-dynamic-run/restart_tests.rs"]
mod restart_tests;
#[path = "workflow-timetravel.rs"]
pub(in crate::units::workflows) mod timetravel;

pub(super) const RECOVERY_EXECUTION_LIMIT: Duration = Duration::from_secs(15);

pub(in crate::units) struct Services<'a> {
    pub storage: &'a ProjectReads,
    pub extensions: &'a axum::http::Extensions,
    pub headers: &'a HeaderMap,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartMode {
    New,
    Existing,
    Recover,
    Fork,
    Resume,
}

#[derive(Clone)]
struct Execution {
    replay: Option<std::sync::Arc<Value>>,
    init_data: Value,
    state: Value,
    request_context: Value,
    step_results: BTreeMap<String, Value>,
    steps: Map<String, Value>,
    path: Vec<String>,
}

impl Execution {
    fn record_output(&mut self, id: &str, started: i64, ended: i64, input: &Value, output: &Value) {
        self.step_results.insert(id.to_owned(), output.clone());
        self.steps.insert(
            id.to_owned(),
            json!({
                "startedAt": started,
                "endedAt": ended,
                "status": "success",
                "input": input,
                "output": output
            }),
        );
    }

    fn record_failure(&mut self, id: &str, started: i64, input: Value, error: Value) {
        self.steps.insert(
            id.to_owned(),
            json!({
                "startedAt": started,
                "endedAt": Utc::now().timestamp_millis(),
                "status": "failed",
                "input": input,
                "error": error
            }),
        );
    }
}

async fn checkpoint(
    services: &Services<'_>,
    run: MountedRun<'_>,
    fence: RunWriteFence<'_>,
    body: &Value,
    result: &Value,
    digest: &str,
    terminal_seq: Option<(i32, usize)>,
    mode: StartMode,
) -> Result<bool, StartError> {
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, Some(fence)).await?;
    super::check_engine_pin(&mut tx, run, Some(digest)).await?;
    let starting = terminal_seq.is_none();
    let existing = mode == StartMode::Existing;
    let adopt = mode == StartMode::Fork && same_replay_plan(&mut tx, run, body).await?;
    match run_admission(&mut *tx, run.workflow_id, run.run_id, run.project_id, true).await? {
        None if (mode == StartMode::Recover) || existing || !starting => return Ok(false),
        Some((_, false)) => return Err(StartError::ForeignRun),
        Some((status, true)) if starting && mode == StartMode::Resume => {
            timetravel::claim_resume(&mut tx, run, body, &status).await?;
            tx.commit().await?;
            return Ok(true);
        }
        None if mode == StartMode::Resume => return Ok(false),
        Some(_) if starting && mode == StartMode::Fork && !adopt => return Err(StartError::OwnedRun),
        Some((status, true))
            if (existing || adopt || mode == StartMode::Recover) && starting && status == "running" =>
        {
            tx.commit().await?;
            return Ok(true);
        }
        Some((status, true)) if starting && mode == StartMode::Recover && status == "waiting" => {
            claim_waiting(&mut tx, run, &status).await?;
            tx.commit().await?;
            return Ok(true);
        }
        Some((status, true)) if starting && mode == StartMode::Recover => {
            return Err(StartError::StartState(status));
        }
        Some((status, true)) if status != if starting { "pending" } else { "running" } => {
            return Err(StartError::StartState(status));
        }
        _ => {}
    }
    let key = journal::RunKey {
        workflow: run.workflow_id,
        run: run.run_id,
        digest,
    };
    if let Some((seq, index)) = terminal_seq {
        let record = native::terminal(index, result);
        journal::append_tx(&mut tx, key, fence, seq, &record).await?;
    }
    let mut header = execution_header(result, body.get("requestContext"), run.workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(digest);
    if starting && mode == StartMode::Fork {
        header["scarlettReplay"] = body["scarlettReplay"].clone();
    }
    checkpoint_execution(
        &mut tx,
        run.workflow_id,
        fence,
        body["resourceId"].as_str(),
        run.project_id,
        result,
        &header,
        body.get("initialState"),
    )
    .await?;
    if starting {
        let mut record = native::admitted(run.workflow, &result["input"], body);
        if let Some(identity) = recovery::admission_identity(services, run.project_id) {
            record["executionIdentity"] = identity;
        }
        journal::append_tx(&mut tx, key, fence, 1, &record).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn same_replay_plan(
    tx: &mut Transaction<'_, Postgres>,
    run: MountedRun<'_>,
    body: &Value,
) -> Result<bool, StartError> {
    let same: Option<bool> = sqlx::query_scalar(
        "SELECT header->'scarlettReplay' = $4::jsonb FROM public.scarlett_workflow_runs
          WHERE workflow_name = $1 AND run_id = $2 AND ($3::text IS NULL OR project_id = $3)",
    )
    .bind(run.workflow_id)
    .bind(run.run_id)
    .bind(run.project_id)
    .bind(&body["scarlettReplay"])
    .fetch_optional(&mut **tx)
    .await?;
    Ok(same.unwrap_or(false))
}

async fn claim_waiting(
    tx: &mut Transaction<'_, Postgres>,
    run: MountedRun<'_>,
    status: &str,
) -> Result<(), StartError> {
    let updated = sqlx::query(
        "UPDATE public.scarlett_workflow_runs
          SET status = 'running', header = jsonb_set(header, '{status}', '\"running\"'::jsonb, true)
         WHERE workflow_name = $1 AND run_id = $2 AND status = 'waiting'
           AND ($3::text IS NULL OR project_id = $3)",
    )
    .bind(run.workflow_id)
    .bind(run.run_id)
    .bind(run.project_id)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(StartError::StartState(status.to_owned()));
    }
    Ok(())
}

async fn execute(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    admission_body: &Value,
    fence: RunWriteFence<'_>,
    digest: &str,
    input: Value,
    mode: StartMode,
) -> Result<Option<Value>, StartError> {
    let mut result = json!({"runId":run.run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":input});
    if !checkpoint(services, run, fence, body, &result, digest, None, mode).await? {
        return Ok(None);
    }
    #[cfg(test)]
    if services.extensions.get::<timetravel::AdmissionInterrupt>().is_some() && mode == StartMode::Fork {
        return Err(StartError::StartState("Interrupted after admission".to_owned()));
    }
    let execution = Execution {
        replay: None,
        init_data: input.clone(),
        state: body
            .get("initialState")
            .cloned()
            .unwrap_or_else(|| json!({})),
        request_context: body
            .get("requestContext")
            .cloned()
            .unwrap_or_else(|| json!({})),
        step_results: BTreeMap::new(),
        steps: Map::new(),
        path: Vec::new(),
    };
    let (execution, outcome, terminal_seq) = match native::run(
        services, execution, run, fence, digest, input, admission_body, mode,
    )
    .await?
    {
        native::Driven::Settled(execution, outcome, terminal_seq) => {
            (execution, outcome, terminal_seq)
        }
        native::Driven::Suspended(execution) => {
            return timetravel::suspend(run, fence, body, digest, execution).await.map(Some);
        }
        native::Driven::Deferred => return Err(StartError::RecoveryDeferred),
    };
    result["steps"] = Value::Object(execution.steps);
    let mut path = execution.path;
    if execution.replay.is_some() {
        let mut seen = std::collections::HashSet::new();
        path.retain(|key| seen.insert(key.clone()));
    }
    result["stepExecutionPath"] = json!(path);
    result["input"] = execution.init_data;
    match outcome {
        Ok(output) => {
            result["status"] = json!("success");
            result["result"] = output;
        }
        Err(error) => {
            result["status"] = json!("failed");
            result["error"] = error;
        }
    }
    let mut restored;
    let body = if execution.replay.is_some() && mode == StartMode::Recover {
        restored = body.clone();
        restored["requestContext"] = execution.request_context;
        restored["initialState"] = execution.state;
        &restored
    } else {
        body
    };
    if !checkpoint(services, run, fence, body, &result, digest, Some(terminal_seq), mode).await? {
        return Ok(None);
    }
    Ok(Some(result))
}

async fn recover(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
) -> Result<Value, Response> {
    start_mode(services, run, body, body, StartMode::Recover).await
}

async fn recover_with_admission(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    admission_body: &Value,
) -> Result<Value, Response> {
    start_mode(services, run, body, admission_body, StartMode::Recover).await
}

async fn start(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    existing: bool,
) -> Result<Value, Response> {
    start_mode(
        services,
        run,
        body,
        body,
        if existing {
            StartMode::Existing
        } else {
            StartMode::New
        },
    )
    .await
}

async fn start_mode(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    admission_body: &Value,
    mode: StartMode,
) -> Result<Value, Response> {
    let headers = services.headers;
    let digest = engine::fingerprint(run.workflow).map_err(|cause| {
        error(
            StatusCode::BAD_REQUEST,
            &format!("Invalid workflow definition: {cause}"),
            headers,
        )
    })?;
    let input = body.get("inputData").cloned().unwrap_or_else(|| json!({}));
    let empty = json!({});
    for (field, schema) in [
        ("inputData", "inputSchema"),
        ("initialState", "stateSchema"),
        ("requestContext", "requestContextSchema"),
    ] {
        if let Some(schema) = run.workflow.get(schema).filter(|schema| !schema.is_null())
            && !matches_schema(body.get(field).unwrap_or(&empty), schema)
        {
            return Err(error(
                StatusCode::BAD_REQUEST,
                &format!("Workflow {field} does not match its schema"),
                headers,
            ));
        }
    }
    let owner_id = uuid::Uuid::new_v4().to_string();
    let lease = WorkflowLeaseRequest {
        run_id: run.run_id,
        owner_id: &owner_id,
        lease_ttl_ms: None,
        force: false,
        back_off: false,
    };
    let deadline = (mode == StartMode::Recover)
        .then(|| tokio::time::Instant::now() + RECOVERY_EXECUTION_LIMIT);
    let lease_result = with_cancelable_workflow_run_lease(run.pool, lease, async |fence| {
        let execution = execute(services, run, body, admission_body, fence, &digest, input, mode);
        match deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, execution).await {
                Ok(result) => result,
                Err(_) => Err(StartError::RecoveryTimeout),
            },
            None => execution.await,
        }
    })
    .await;
    if mode == StartMode::Recover
        && matches!(
            &lease_result,
            Ok(LeasedWorkflowRun::Settled(Some(Err(StartError::RecoveryDeferred))))
                | Ok(LeasedWorkflowRun::LostOwnership(Some(Err(
                    StartError::RecoveryDeferred
                ))))
        )
    {
        return Ok(json!({"runId":run.run_id,"status":"running","deferred":true}));
    }
    let (settled, lost_ownership) = match lease_result {
        Ok(LeasedWorkflowRun::Settled(Some(result))) => (result, false),
        Ok(LeasedWorkflowRun::LostOwnership(Some(result))) => (result, true),
        Ok(
            LeasedWorkflowRun::LostOwnership(None)
            | LeasedWorkflowRun::Settled(None)
            | LeasedWorkflowRun::Contended(_),
        ) => return Err(owner_conflict(headers)),
        Err(cause) => {
            tracing::warn!(%cause, "Workflow lease failed");
            return Err(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error starting workflow run",
                headers,
            ));
        }
    };
    start_outcome(settled, lost_ownership, headers)
}

fn start_outcome(
    settled: Result<Option<Value>, StartError>,
    lost_ownership: bool,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    match settled {
        // Another executor took the run over before this one finished: never report success.
        Ok(Some(_)) if lost_ownership => Err(owner_conflict(headers)),
        Ok(Some(result)) => Ok(result),
        Ok(None) => Err(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        )),
        Err(cause) => Err(checkpoint_failure(
            cause,
            "Error starting workflow run",
            headers,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_lost_its_lease_never_reports_success() {
        let headers = HeaderMap::new();
        let result = json!({"status": "success"});
        assert_eq!(
            start_outcome(Ok(Some(result.clone())), false, &headers).ok(),
            Some(result.clone())
        );
        let status = |outcome: Result<Value, Response>| outcome.err().map(|r| r.status());
        assert_eq!(
            status(start_outcome(Ok(Some(result)), true, &headers)),
            Some(StatusCode::CONFLICT)
        );
        assert_eq!(
            status(start_outcome(Ok(None), true, &headers)),
            Some(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            status(start_outcome(Err(StartError::OwnedRun), true, &headers)),
            Some(StatusCode::CONFLICT)
        );
    }

    #[tokio::test]
    async fn dropping_the_start_handle_detaches_the_workflow_start() {
        let started = std::sync::Arc::new(tokio::sync::Notify::new());
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = {
            let started = started.clone();
            let release = release.clone();
            let finished = finished.clone();
            spawn_detached(async move {
                started.notify_one();
                release.notified().await;
                finished.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        };
        drop(task);
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("detached start did not run");
        assert!(!finished.load(std::sync::atomic::Ordering::SeqCst));
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !finished.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("detached start did not finish");
    }
}

pub(in crate::units) async fn lookup(
    storage: &ProjectReads,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    if super::super::reserved_workflow_id(id) {
        return Err(error(StatusCode::NOT_FOUND, "Workflow not found", headers));
    }
    match workflow_live_catalog::get_active(&storage.pool, scope, id).await {
        Ok(Some(definition)) => Ok(definition),
        Ok(None) => Err(error(StatusCode::NOT_FOUND, "Workflow not found", headers)),
        Err(cause) => {
            tracing::error!(%cause,"Could not load workflow definition");
            Err(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error getting workflow",
                headers,
            ))
        }
    }
}

pub(in crate::units) fn run_new<'a>(
    services: &'a Services<'_>,
    scope: &'a StoredScope,
    workflow_id: &'a str,
    body: &'a Value,
) -> BoxFuture<'a, Result<Value, Response>> {
    run_with_id(services, scope, workflow_id, body, uuid::Uuid::new_v4().to_string())
}

fn run_with_id<'a>(
    services: &'a Services<'_>,
    scope: &'a StoredScope,
    workflow_id: &'a str,
    body: &'a Value,
    run_id: String,
) -> BoxFuture<'a, Result<Value, Response>> {
    Box::pin(async move {
        let workflow = lookup(services.storage, scope, workflow_id, services.headers).await?;
        let project_id = scope.project_key().to_owned();
        let run = MountedRun {
            pool: &services.storage.pool,
            workflow_id,
            workflow: &workflow,
            run_id: &run_id,
            project_id: Some(&project_id),
        };
        start(services, run, body, false).await
    })
}

fn spawn_detached<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    crate::units::background_tasks::spawn(future)
}

pub(in crate::units::workflows) async fn handle(
    storage: &ProjectReads,
    scope: &StoredScope,
    workflow_id: &str,
    workflow: &Value,
    requested: Option<&str>,
    route: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let existing = route == "start";
    let older_data = route == "stream-legacy";
    let streaming = route == "stream" || older_data;
    let async_reply = route == "start-async";
    let generated;
    let run_id = match requested.filter(|id| !id.is_empty()) {
        Some(run_id) => run_id,
        None if async_reply => {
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
    let mut extensions = request.extensions().clone();
    extensions.insert(scope.clone());
    let body = match workflow_execution_body(request, headers, !streaming).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let storage = storage.clone();
    let workflow_id = workflow_id.to_owned();
    let workflow = workflow.clone();
    let run_id = run_id.to_owned();
    let failure_headers = headers;
    let headers = headers.clone();
    let project_id = scope.project_key().to_owned();
    let task = spawn_detached(async move {
        let run = MountedRun {
            pool: &storage.pool,
            workflow_id: &workflow_id,
            workflow: &workflow,
            run_id: &run_id,
            project_id: Some(&project_id),
        };
        let services = Services {
            storage: &storage,
            extensions: &extensions,
            headers: &headers,
        };
        match start(&services, run, &body, existing).await {
            Err(response) => response,
            Ok(result) if streaming => workflow_stream::respond_run(
                &workflow_id,
                &run_id,
                &result,
                older_data,
                &headers,
            ),
            Ok(result) if async_reply => native_json(StatusCode::OK, result, &headers),
            Ok(_) => native_json(
                StatusCode::OK,
                json!({"message":"Workflow run started"}),
                &headers,
            ),
        }
    });
    match task.await {
        Ok(response) => response,
        Err(cause) => {
            tracing::error!(%cause, "Workflow start task failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error starting workflow run",
                failure_headers,
            )
        }
    }
}
