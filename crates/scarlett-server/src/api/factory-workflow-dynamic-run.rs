use super::{
    MountedRun, StartError, begin_execution, checkpoint_execution, checkpoint_failure, error,
    execution_header, invalid_query, owner_conflict, run_admission, workflow_execution_body,
};
use crate::units::{
    ProjectReads,
    factory_json_schema::matches_schema,
    factory_scarlett_api_workflow_stream,
    factory_workflow_dynamic_invoke::{invoke_agent, invoke_tool},
    factory_workflow_live_catalog, native_json,
};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::Utc;
use futures_util::future::BoxFuture;
use scarlett_core::workflows::engine::{self, Engine};
use scarlett_runtime::{
    pg::{
        workflow_execution_lease::{
            LeasedWorkflowRun, WorkflowLeaseRequest, with_cancelable_workflow_run_lease,
            with_workflow_run_lease,
        },
        workflow_run_checkpoints::{RunWriteFence, lock_workflow_run_checkpoint},
    },
    workflow::journal,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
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

struct Execution<'a> {
    services: &'a Services<'a>,
    run_id: &'a str,
    init_data: Value,
    state: Value,
    request_context: Value,
    step_results: BTreeMap<String, Value>,
    steps: Map<String, Value>,
    path: Vec<String>,
    stack: Vec<String>,
}

impl Execution<'_> {
    fn branch(&self) -> Self {
        Self {
            services: self.services,
            run_id: self.run_id,
            init_data: self.init_data.clone(),
            state: self.state.clone(),
            request_context: self.request_context.clone(),
            step_results: self.step_results.clone(),
            steps: Map::new(),
            path: Vec::new(),
            stack: self.stack.clone(),
        }
    }

    fn merge_branch(&mut self, branch: Self) {
        for (id, step) in &branch.steps {
            if let Some(output) = step.get("output") {
                self.step_results.insert(id.clone(), output.clone());
            }
        }
        self.steps.extend(branch.steps);
        self.path.extend(branch.path);
    }

    fn merge_nested(&mut self, callsite_id: &str, nested: Self) {
        self.steps.extend(
            nested
                .steps
                .into_iter()
                .map(|(id, step)| (format!("{callsite_id}.{id}"), step)),
        );
        self.path.extend(
            nested
                .path
                .into_iter()
                .map(|id| format!("{callsite_id}.{id}")),
        );
    }

    fn record_output(&mut self, id: &str, started: i64, input: Value, output: Value) {
        self.step_results.insert(id.to_owned(), output.clone());
        self.steps.insert(
            id.to_owned(),
            json!({
                "startedAt": started,
                "endedAt": Utc::now().timestamp_millis(),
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

    fn run_nested<'a>(
        &'a mut self,
        workflow_id: &'a str,
        callsite_id: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<Value, Value>> {
        Box::pin(async move {
            if self.stack.len() >= 32 {
                return Err(json!({"message":"Workflow nesting exceeds 32 levels"}));
            }
            if self.stack.iter().any(|active| active == workflow_id) {
                return Err(json!({"message": format!("Nested workflow cycle at {workflow_id}")}));
            }
            let definition = factory_workflow_live_catalog::get_active(&self.services.storage.pool, workflow_id)
            .await
            .map_err(|error| json!({"message": format!("Unable to read nested workflow {workflow_id}: {error}")}))?
            .ok_or_else(|| json!({"message": format!("Active nested workflow {workflow_id} not found")}))?;
            let nested_engine = engine::admit(&definition)
                .map_err(|error| json!({"message": format!("Nested workflow {workflow_id} is invalid: {error}")}))?;
            if nested_engine == Engine::ScarlettV1 {
                return Err(
                    json!({"message": format!("Nested Scarlett workflow {workflow_id} is not supported on this execution path")}),
                );
            }
            if definition
                .get("inputSchema")
                .is_some_and(|schema| !matches_schema(input, schema))
            {
                return Err(
                    json!({"message": format!("Nested workflow {workflow_id} input does not match inputSchema")}),
                );
            }
            let graph = definition
            .get("graph")
            .and_then(Value::as_array)
            .ok_or_else(|| json!({"message": format!("Nested workflow {workflow_id} has no graph array")}))?;
            let mut nested = self.branch();
            nested.stack.push(workflow_id.to_owned());

            nested.init_data = input.clone();
            nested.step_results.clear();
            let output = nested.run_graph(graph, input.clone()).await.and_then(|output| {
            if definition.get("outputSchema").is_some_and(|schema| !matches_schema(&output, schema)) {
                Err(json!({"message": format!("Nested workflow {workflow_id} result does not match outputSchema")}))
            } else {
                Ok(output)
            }
        });
            self.merge_nested(callsite_id, nested);
            output
        })
    }
}

async fn checkpoint(
    run: MountedRun<'_>,
    fence: RunWriteFence<'_>,
    body: &Value,
    result: &Value,
    existing: bool,
    engine: Engine,
    digest: Option<&str>,
    input: &Value,
    terminal_seq: Option<i32>,
    mode: StartMode,
) -> Result<bool, StartError> {
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, Some(fence)).await?;
    super::check_engine_pin(&mut tx, run, digest).await?;
    let starting = result["status"] == "running";
    match run_admission(&mut *tx, run.workflow_id, run.run_id, true).await? {
        None if (mode == StartMode::Recover) || existing || !starting => return Ok(false),
        Some((_, false)) => return Err(StartError::ForeignRun),
        Some((status, true))
            if (existing || mode == StartMode::Recover)
                && starting
                && engine == Engine::ScarlettV1
                && status == "running" =>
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
    if engine == Engine::ScarlettV1 && !starting {
        let digest = digest
            .ok_or_else(|| StartError::StartState("Missing Scarlett workflow digest".to_owned()))?;
        let seq = terminal_seq.ok_or_else(|| {
            StartError::StartState("Missing Scarlett terminal sequence".to_owned())
        })?;
        let key = journal::RunKey {
            workflow: run.workflow_id,
            run: run.run_id,
            digest,
        };
        let record = native::terminal(seq, result);
        journal::append_tx(&mut tx, key, fence, seq, &record).await?;
    }
    let mut header = execution_header(result, body.get("requestContext"), run.workflow, Utc::now());
    if engine == Engine::ScarlettV1 {
        header["scarlettEngine"] = json!("scarlett-v1");
        header["scarlettDigest"] = json!(digest.unwrap_or_default());
    }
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
    if engine == Engine::ScarlettV1 && starting {
        let digest = digest
            .ok_or_else(|| StartError::StartState("Missing Scarlett workflow digest".to_owned()))?;
        let key = journal::RunKey {
            workflow: run.workflow_id,
            run: run.run_id,
            digest,
        };
        let record = native::admitted(run.workflow, input, body);
        journal::append_tx(&mut tx, key, fence, 1, &record).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn execute(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    existing: bool,
    fence: RunWriteFence<'_>,
    workflow_engine: Engine,
    digest: Option<&str>,
    input: Value,
    mode: StartMode,
) -> Result<Option<Value>, StartError> {
    let mut result = json!({"runId":run.run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":input});
    if !checkpoint(
        run,
        fence,
        body,
        &result,
        existing,
        workflow_engine,
        digest,
        &input,
        None,
        mode,
    )
    .await?
    {
        return Ok(None);
    }
    let mut execution = Execution {
        services,
        run_id: run.run_id,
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
        stack: vec![run.workflow_id.to_owned()],
    };
    let mut terminal_seq = None;
    let outcome = if workflow_engine == Engine::ScarlettV1 {
        let digest = digest
            .ok_or_else(|| StartError::StartState("Missing Scarlett workflow digest".to_owned()))?;
        let (outcome, seq) = native::run(&mut execution, run, fence, digest, input, body).await?;
        terminal_seq = Some(seq);
        outcome
    } else {
        match run.workflow["graph"].as_array() {
            Some(graph) => execution.run_graph(graph, input).await,
            None => Err(json!({"message":"Workflow graph must be an array"})),
        }
    };
    let outcome = if workflow_engine == Engine::ScarlettV1 {
        outcome
    } else {
        outcome.and_then(|output| {
            if matches_schema(&output, &run.workflow["outputSchema"]) {
                Ok(output)
            } else {
                Err(json!({"message":"Workflow result does not match outputSchema"}))
            }
        })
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
    if !checkpoint(
        run,
        fence,
        body,
        &result,
        true,
        workflow_engine,
        digest,
        &result["input"],
        terminal_seq,
        mode,
    )
    .await?
    {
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
    let existing = mode == StartMode::Existing;
    let workflow_engine = engine::admit(run.workflow).map_err(|cause| {
        error(
            StatusCode::BAD_REQUEST,
            &format!("Invalid workflow definition: {cause}"),
            headers,
        )
    })?;
    if workflow_engine == Engine::ScarlettV1 {
        let graph = run
            .workflow
            .get("graph")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                error(
                    StatusCode::BAD_REQUEST,
                    "Scarlett workflow graph must be an array",
                    headers,
                )
            })?;
        if let Err(cause) = scarlett_runtime::workflow::native::check(graph) {
            return Err(error(StatusCode::BAD_REQUEST, &cause, headers));
        }
    }
    let input = body.get("inputData").cloned().unwrap_or_else(|| json!({}));
    let digest = (workflow_engine == Engine::ScarlettV1)
        .then(|| engine::fingerprint(run.workflow))
        .transpose()
        .map_err(|cause| error(StatusCode::BAD_REQUEST, &cause, headers))?;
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
    if workflow_engine == Engine::ScarlettV1 {
        let lease_result = with_cancelable_workflow_run_lease(run.pool, lease, async |fence| {
            execute(
                services,
                run,
                body,
                existing,
                fence,
                workflow_engine,
                digest.as_deref(),
                input.clone(),
                mode,
            )
            .await
        })
        .await;
        let (settled, lost_ownership) = match lease_result {
            Ok(LeasedWorkflowRun::Settled(Some(result))) => (result, false),
            Ok(LeasedWorkflowRun::LostOwnership(Some(result))) => (result, true),
            Ok(LeasedWorkflowRun::LostOwnership(None)) => return Err(owner_conflict(headers)),
            Ok(LeasedWorkflowRun::Settled(None)) => return Err(owner_conflict(headers)),
            Ok(LeasedWorkflowRun::Contended(_)) => return Err(owner_conflict(headers)),
            Err(cause) => {
                tracing::warn!(%cause, "Workflow lease failed");
                return Err(error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error starting workflow run",
                    headers,
                ));
            }
        };
        return start_outcome(settled, lost_ownership, headers);
    }
    let lease_result = with_workflow_run_lease(run.pool, lease, async |fence| {
        execute(
            services,
            run,
            body,
            existing,
            fence,
            workflow_engine,
            digest.as_deref(),
            input.clone(),
            mode,
        )
        .await
    })
    .await;
    let (settled, lost_ownership) = match lease_result {
        Ok(LeasedWorkflowRun::Settled(result)) => (result, false),
        Ok(LeasedWorkflowRun::LostOwnership(result)) => (result, true),
        Ok(LeasedWorkflowRun::Contended(_)) => return Err(owner_conflict(headers)),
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
}

pub(in crate::units) async fn lookup(
    storage: &ProjectReads,
    id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let result = async { factory_workflow_live_catalog::get_active(&storage.pool, id).await }.await;
    match result {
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
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id,
        workflow,
        run_id,
    };
    let extensions = request.extensions().clone();
    let services = Services {
        storage,
        extensions: &extensions,
        headers,
    };
    let body = match workflow_execution_body(request, headers, !streaming).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match start(&services, run, &body, existing).await {
        Err(response) => response,
        Ok(result) if streaming => factory_scarlett_api_workflow_stream::respond_run(
            workflow_id,
            run_id,
            &result,
            false,
            headers,
        ),
        Ok(_) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run started"}),
            headers,
        ),
    }
}
