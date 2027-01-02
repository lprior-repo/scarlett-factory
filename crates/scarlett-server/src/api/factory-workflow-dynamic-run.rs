use super::{
    MountedRun, StartError, begin_execution, checkpoint_execution, checkpoint_failure, error,
    execution_header, invalid_query, owner_conflict, run_admission, workflow_execution_body,
};
use crate::units::{
    ProjectReads, factory_json_schema::matches_schema, factory_scarlett_api_workflow_stream,
    factory_workflow_live_catalog, native_json,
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
use std::collections::BTreeMap;
use std::time::Duration;
#[path = "factory-workflow-dynamic-run/durable_timer.rs"]
mod durable_timer;
#[path = "factory-workflow-dynamic-run/graph.rs"]
mod graph;
#[path = "factory-workflow-dynamic-run/native.rs"]
mod native;
#[cfg(test)]
#[path = "factory-workflow-dynamic-run/native_tests.rs"]
mod native_tests;
#[path = "factory-workflow-dynamic-run/recovery.rs"]
pub(in crate::units) mod recovery;
#[cfg(test)]
#[path = "factory-workflow-dynamic-run/recovery_tests.rs"]
mod recovery_tests;
#[path = "factory-workflow-dynamic-run/remote.rs"]
pub(in crate::units::factory_scarlett_api_workflows) mod remote;
#[cfg(test)]
#[path = "factory-workflow-dynamic-run/restart_tests.rs"]
mod restart_tests;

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
}

struct Execution {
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
    run: MountedRun<'_>,
    fence: RunWriteFence<'_>,
    body: &Value,
    result: &Value,
    digest: &str,
    terminal_seq: Option<i32>,
    mode: StartMode,
) -> Result<bool, StartError> {
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, Some(fence)).await?;
    super::check_engine_pin(&mut tx, run, Some(digest)).await?;
    let starting = terminal_seq.is_none();
    let existing = mode == StartMode::Existing;
    match run_admission(&mut *tx, run.workflow_id, run.run_id, true).await? {
        None if (mode == StartMode::Recover) || existing || !starting => return Ok(false),
        Some((_, false)) => return Err(StartError::ForeignRun),
        Some((status, true))
            if (existing || mode == StartMode::Recover) && starting && status == "running" =>
        {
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
    if let Some(seq) = terminal_seq {
        let record = native::terminal(seq, result);
        journal::append_tx(&mut tx, key, fence, seq, &record).await?;
    }
    let mut header = execution_header(result, body.get("requestContext"), run.workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(digest);
    checkpoint_execution(
        &mut tx,
        run.workflow_id,
        fence,
        body["resourceId"].as_str(),
        result,
        &header,
        body.get("initialState"),
    )
    .await?;
    if starting {
        let record = native::admitted(run.workflow, &result["input"], body);
        journal::append_tx(&mut tx, key, fence, 1, &record).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn execute(
    run: MountedRun<'_>,
    body: &Value,
    fence: RunWriteFence<'_>,
    digest: &str,
    input: Value,
    mode: StartMode,
) -> Result<Option<Value>, StartError> {
    let mut result = json!({"runId":run.run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":input});
    if !checkpoint(run, fence, body, &result, digest, None, mode).await? {
        return Ok(None);
    }
    let execution = Execution {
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
        execution, run, fence, digest, input, body, mode,
    )
    .await?
    {
        native::Driven::Settled(execution, outcome, terminal_seq) => {
            (execution, outcome, terminal_seq)
        }
        native::Driven::Deferred => return Err(StartError::RecoveryDeferred),
    };
    result["steps"] = Value::Object(execution.steps);
    result["stepExecutionPath"] = json!(execution.path);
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
    if !checkpoint(run, fence, body, &result, digest, Some(terminal_seq), mode).await? {
        return Ok(None);
    }
    Ok(Some(result))
}

async fn recover(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
) -> Result<Value, Response> {
    start_mode(services, run, body, StartMode::Recover).await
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
        let execution = execute(run, body, fence, &digest, input, mode);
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
    id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    if super::super::reserved_workflow_id(id) {
        return Err(error(StatusCode::NOT_FOUND, "Workflow not found", headers));
    }
    match factory_workflow_live_catalog::get_active(&storage.pool, id).await {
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
    workflow_id: &'a str,
    body: &'a Value,
) -> BoxFuture<'a, Result<Value, Response>> {
    Box::pin(async move {
        let workflow = lookup(services.storage, workflow_id, services.headers).await?;
        let run_id = uuid::Uuid::new_v4().to_string();
        let run = MountedRun {
            pool: &services.storage.pool,
            workflow_id,
            workflow: &workflow,
            run_id: &run_id,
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

pub(in crate::units::factory_scarlett_api_workflows) async fn handle(
    storage: &ProjectReads,
    workflow_id: &str,
    workflow: &Value,
    requested: Option<&str>,
    route: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let existing = route == "start";
    let streaming = route == "stream";
    let Some(run_id) = requested.filter(|id| !id.is_empty()) else {
        return invalid_query(
            "runId",
            "Invalid input: expected string, received undefined",
            headers,
        );
    };
    let extensions = request.extensions().clone();
    let body = match workflow_execution_body(request, headers, !streaming).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let storage = storage.clone();
    let workflow_id = workflow_id.to_owned();
    let workflow = workflow.clone();
    let run_id = run_id.to_owned();
    let headers = headers.clone();
    let task = spawn_detached(async move {
        let run = MountedRun {
            pool: &storage.pool,
            workflow_id: &workflow_id,
            workflow: &workflow,
            run_id: &run_id,
        };
        let services = Services {
            storage: &storage,
            extensions: &extensions,
            headers: &headers,
        };
        match start(&services, run, &body, existing).await {
            Err(response) => response,
            Ok(result) if streaming => factory_scarlett_api_workflow_stream::respond_run(
                &workflow_id,
                &run_id,
                &result,
                false,
                &headers,
            ),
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
                &headers,
            )
        }
    }
}
