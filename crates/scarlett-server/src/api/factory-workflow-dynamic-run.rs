use super::{
    MountedRun, StartError, begin_execution, checkpoint_execution, checkpoint_failure, error,
    execution_header, invalid_query, owner_conflict, run_admission, workflow_execution_body,
};
use crate::units::{
    ProjectReads, factory_scarlett_api_stored_extra as store, factory_scarlett_api_workflow_stream,
    factory_workflow_dynamic_invoke::{invoke_agent, invoke_tool, matches_schema},
    factory_workflow_live_catalog, native_json,
};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::Utc;
use futures_util::future::BoxFuture;
use scarlett_runtime::pg::{
    workflow_execution_lease::{LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease},
    workflow_run_checkpoints::{RunWriteFence, lock_workflow_run_checkpoint},
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::Arc};
#[path = "factory-workflow-dynamic-run/graph.rs"]
mod graph;
#[path = "factory-workflow-dynamic-run/remote.rs"]
pub(in crate::units::factory_scarlett_api_workflows) mod remote;

pub(in crate::units) struct Services<'a> {
    pub storage: &'a ProjectReads,
    pub readiness: Arc<store::Readiness>,
    pub extensions: &'a axum::http::Extensions,
    pub headers: &'a HeaderMap,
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
) -> Result<bool, StartError> {
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, Some(fence)).await?;
    let starting = result["status"] == "running";
    match run_admission(&mut *tx, run.workflow_id, run.run_id, true).await? {
        None if existing || !starting => return Ok(false),
        Some((_, false)) => return Err(StartError::ForeignRun),
        Some((status, true)) if status != if starting { "pending" } else { "running" } => {
            return Err(StartError::StartState(status));
        }
        _ => {}
    }
    let header = execution_header(result, body.get("requestContext"), run.workflow, Utc::now());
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
    tx.commit().await?;
    Ok(true)
}

async fn execute(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    existing: bool,
    fence: RunWriteFence<'_>,
) -> Result<Option<Value>, StartError> {
    let mut result =
        json!({"runId":run.run_id,"status":"running","steps":{},"stepExecutionPath":[]});
    if !checkpoint(run, fence, body, &result, existing).await? {
        return Ok(None);
    }
    let input = body.get("inputData").cloned().unwrap_or_else(|| json!({}));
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
    let outcome = match run.workflow["graph"].as_array() {
        Some(graph) => execution.run_graph(graph, input).await,
        None => Err(json!({"message":"Workflow graph must be an array"})),
    }
    .and_then(|output| {
        if matches_schema(&output, &run.workflow["outputSchema"]) {
            Ok(output)
        } else {
            Err(json!({"message":"Workflow result does not match outputSchema"}))
        }
    });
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
    if !checkpoint(run, fence, body, &result, true).await? {
        return Ok(None);
    }
    Ok(Some(result))
}

async fn start(
    services: &Services<'_>,
    run: MountedRun<'_>,
    body: &Value,
    existing: bool,
) -> Result<Value, Response> {
    let headers = services.headers;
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
    let (settled, lost_ownership) = match with_workflow_run_lease(run.pool, lease, async |fence| {
        execute(services, run, body, existing, fence).await
    })
    .await
    {
        Ok(LeasedWorkflowRun::Settled(result)) => (result, false),
        Ok(LeasedWorkflowRun::LostOwnership(result)) => (result, true),
        Ok(LeasedWorkflowRun::Contended(_)) => return Err(owner_conflict(headers)),
        Err(cause) => {
            tracing::warn!(%cause,"Workflow lease failed");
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
    readiness: &store::Readiness,
    id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let result = async {
        store::ensure_tables(&storage.pool, readiness).await?;
        factory_workflow_live_catalog::get_active(&storage.pool, id).await
    }
    .await;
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
        let workflow = lookup(
            services.storage,
            &services.readiness,
            workflow_id,
            services.headers,
        )
        .await?;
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
    readiness: Arc<store::Readiness>,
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
        readiness,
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
