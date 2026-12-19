use super::super::{
    ProjectReads, factory_mastra_api_stored_extra as store,
    factory_mastra_api_workflow_stream as stream, factory_mastra_api_workflows::dynamic::Services,
    factory_request_auth::resolve_request_auth, native_json,
};
use super::{
    BUILDER_GRAPHS, duplicate_run_id_issue, invalid_query,
    planning::{self, Checkpoint, Engine, Project, Transition},
};
use axum::{
    body::Body,
    extract::Request,
    http::{Extensions, HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::pg::{
    workflow_execution_lease::{LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease},
    workflow_run_checkpoints::{
        RunWriteFence, WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
    },
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::oneshot;
const WORKFLOW: &str = "workflow-builder";
const PLANNING: &str = "planning-and-approval";
const EXECUTE: &str = "task-execution";
const MARKER: &str = "__scarlettNativeWorkflowBuilder";
const MISSING: Failure = Failure(StatusCode::NOT_FOUND, "Workflow run not found");
const CONFLICT: Failure = Failure(
    StatusCode::CONFLICT,
    "Workflow run is already running or no longer in the requested state",
);
const STORE_ERROR: Failure = Failure(
    StatusCode::INTERNAL_SERVER_ERROR,
    "Error persisting workflow run",
);
#[derive(Debug, Clone, Copy)]
struct Failure(StatusCode, &'static str);
impl Failure {
    fn response(self, headers: &HeaderMap) -> Response {
        native_json(self.0, json!({"error":self.1}), headers)
    }
}

pub(super) fn info(action: &str) -> Option<Value> {
    let name = super::action_workflow(action);
    let mut graphs = serde_json::from_str::<Value>(BUILDER_GRAPHS).ok()?;
    let graph = graphs.get_mut(name)?.take();
    let mut steps = Map::new();
    fn collect(graph: &Value, steps: &mut Map<String, Value>) {
        if let Some(nodes) = graph.as_array() {
            for node in nodes {
                collect(node, steps);
            }
        }
        if let Some(id) = graph["step"]["id"].as_str() {
            steps.insert(id.into(), graph["step"].clone());
        }
        if let Some(children) = graph.get("steps") {
            collect(children, steps);
        }
    }
    collect(&graph, &mut steps);
    Some(
        json!({"name":name,"origin":"code","stepGraph":graph,"steps":steps,"allSteps":steps,"isProcessorWorkflow":false,"options":{"validateInputs":true,"emitStepEvents":true}}),
    )
}
#[derive(Clone)]
struct OwnedWriteFence {
    run_id: String,
    generation: i64,
    owner_id: String,
}
impl OwnedWriteFence {
    fn new(fence: RunWriteFence<'_>) -> Self {
        Self {
            run_id: fence.run_id.to_owned(),
            generation: fence.generation,
            owner_id: fence.owner_id.to_owned(),
        }
    }
    fn borrowed(&self) -> RunWriteFence<'_> {
        RunWriteFence {
            run_id: &self.run_id,
            generation: self.generation,
            owner_id: &self.owner_id,
        }
    }
}
struct Job {
    storage: ProjectReads,
    readiness: Arc<store::Readiness>,
    headers: HeaderMap,
    extensions: Extensions,
    owner: String,
    id: String,
    context: Value,
    data: Value,
    resume_step: Option<Value>,
    root: PathBuf,
    operation: Operation,
}
#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Start,
    Create,
    Resume,
}
async fn read(pool: &PgPool, id: &str, owner: &str) -> Result<Option<Value>, Failure> {
    let Some(row) = read_v2_workflow_run_detail(pool, WORKFLOW, id)
        .await
        .map_err(|_| STORE_ERROR)?
    else {
        return Ok(None);
    };
    if row.resource_id.as_deref().is_some_and(|r| r != owner) {
        return Err(MISSING);
    }
    let mut snapshot = row.snapshot;
    snapshot["steps"] = snapshot["context"].take();
    Ok(Some(snapshot))
}
impl Job {
    fn project_key(&self) -> String {
        use sha2::{Digest, Sha256};
        format!(
            "{:x}",
            Sha256::digest(self.root.as_os_str().as_encoded_bytes())
        )
    }
    async fn prepare(&self) -> Result<(Value, Option<Checkpoint>), Failure> {
        let previous = read(&self.storage.pool, &self.id, &self.owner).await?;
        if self.operation == Operation::Resume {
            let mut run = previous.ok_or(MISSING)?;
            if run["status"] != "suspended" || run[MARKER] != self.project_key() {
                return Err(CONFLICT);
            }
            let state: Checkpoint =
                serde_json::from_value(run["value"]["workflowBuilderState"].take())
                    .map_err(|_| CONFLICT)?;
            if let Some(step) = &self.resume_step {
                let leaf = if state.label() == "task-approval" {
                    "task-approval"
                } else {
                    "planning-iteration"
                };
                let valid = match step {
                    Value::String(id) => id == PLANNING || id == leaf || id == state.label(),
                    Value::Array(ids) => {
                        matches!(ids.as_slice(), [parent, child] if parent == PLANNING && child == leaf)
                    }
                    _ => false,
                };
                if !valid {
                    return Err(Failure(StatusCode::BAD_REQUEST, "Invalid resume step"));
                }
            }
            if !state.validate(&self.data) {
                return Err(Failure(
                    StatusCode::BAD_REQUEST,
                    "Invalid resumeData for the suspended step",
                ));
            }
            return Ok((run, Some(state)));
        }
        match previous {
            Some(run) if run["status"] == "pending" => Ok((run, None)),
            Some(_) => Err(CONFLICT),
            None if self.operation == Operation::Start => Err(MISSING),
            None => {
                let mut graph =
                    serde_json::from_str::<Value>(BUILDER_GRAPHS).map_err(|_| STORE_ERROR)?;
                Ok((
                    json!({"runId":self.id,"status":"pending","activePaths":[],"activeStepsPath":{},"waitingPaths":{},"resumeLabels":{},"suspendedPaths":{},"serializedStepGraph":graph[WORKFLOW].take(),"stepExecutionPath":[],"steps":{}}),
                    None,
                ))
            }
        }
    }
    async fn write(
        &self,
        run: &mut Value,
        state: Option<&Value>,
        expected: &str,
        fence: &OwnedWriteFence,
    ) -> Result<(), Failure> {
        run["timestamp"] = json!(chrono::Utc::now().timestamp_millis());
        let header = run.as_object_mut().ok_or(STORE_ERROR)?;
        let steps = header.remove("steps").ok_or(STORE_ERROR)?;
        header.remove("value");
        header.remove("context");
        let allowed = [expected.to_owned()];
        let result = write_workflow_run_checkpoint(
            &self.storage.pool,
            WorkflowRunCheckpointRequest {
                workflow_name: WORKFLOW,
                run_id: &self.id,
                resource_id: Some(&self.owner),
                thread_id: None,
                header: run,
                steps: steps.as_object().ok_or(STORE_ERROR)?,
                state,
                state_base: None,
                state_patch: None,
                expected_status: Some(&allowed),
                fence: Some(fence.borrowed()),
            },
        )
        .await
        .map_err(|cause| {
            tracing::warn!(%cause,"Builder checkpoint rejected");
            STORE_ERROR
        })?;
        run["steps"] = steps;
        result.ok_or(CONFLICT)?;
        Ok(())
    }
    async fn execute(
        &self,
        fence: OwnedWriteFence,
        admitted: oneshot::Sender<()>,
    ) -> Result<Value, Failure> {
        let (mut run, checkpoint) = self.prepare().await?;
        let expected = if checkpoint.is_some() {
            "suspended"
        } else {
            "pending"
        };
        let step = if checkpoint
            .as_ref()
            .is_some_and(|s| s.label() == "task-approval")
            && self.data["approved"] == true
        {
            EXECUTE
        } else {
            PLANNING
        };
        let mut context = run["requestContext"]
            .take()
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(fields) = self.context.as_object() {
            context.extend(fields.clone());
        }
        context.insert("mastra__resourceId".into(), json!(self.owner));
        run["requestContext"] = Value::Object(context);
        run[MARKER] = Value::String(self.project_key());
        run["status"] = json!("running");
        run["suspendedPaths"] = json!({});
        run["resumeLabels"] = json!({});
        if checkpoint.is_none() {
            run["steps"]["input"] = self.data.clone();
        }
        if step == EXECUTE {
            run["steps"][PLANNING]["status"] = json!("success");
            run["steps"][PLANNING]["resumeData"] = self.data.clone();
        }
        run["stepExecutionPath"] = if step == EXECUTE {
            json!([PLANNING, EXECUTE])
        } else {
            json!([PLANNING])
        };
        run["steps"][step] =
            json!({"status":"running","startedAt":chrono::Utc::now().timestamp_millis()});
        self.write(&mut run, None, expected, &fence).await?;
        let _ = admitted.send(());
        let engine = Engine {
            services: Services {
                storage: &self.storage,
                readiness: self.readiness.clone(),
                extensions: &self.extensions,
                headers: &self.headers,
            },
            run_id: &self.id,
            context: &run["requestContext"],
        };
        let operation = async {
            match checkpoint {
                Some(state) => engine.resume(state, self.data.clone()).await,
                None => engine.start(self.data.clone(), self.root.clone()).await,
            }
        };
        let outcome = tokio::time::timeout(Duration::from_secs(150), operation).await;
        let now = chrono::Utc::now().timestamp_millis();
        let mut state = Value::Null;
        match outcome {
            Ok(Ok(Transition::Suspended(checkpoint))) => {
                let payload = checkpoint.payload();
                let label = checkpoint.label();
                run["status"] = json!("suspended");
                run["suspendedPaths"][step] = json!([4]);
                run["resumeLabels"][label] = json!({"stepId":step});
                run["steps"][step]["suspendedAt"] = json!(now);
                run["steps"][step]["suspendPayload"] = payload.clone();
                run["steps"][step]["output"] = payload;
                state = json!({"workflowBuilderState":checkpoint});
            }
            Ok(Ok(Transition::Completed(value))) => {
                run["status"] = json!("success");
                run["steps"][step]["output"] = value.clone();
                run["result"] = value;
            }
            failure => {
                let message = match failure {
                    Ok(Err(error)) => error.to_string(),
                    _ => "Workflow builder timed out".to_owned(),
                };
                let error = json!({"name":"WorkflowBuilderError","message":message});
                run["status"] = json!("failed");
                run["steps"][step]["error"] = error.clone();
                run["error"] = error;
            }
        }
        run["steps"][step]["status"] = run["status"].clone();
        run["steps"][step]["endedAt"] = json!(now);
        self.write(&mut run, Some(&state), "running", &fence)
            .await?;
        Ok(run)
    }
    async fn run(self, admitted: oneshot::Sender<()>) -> Result<Value, Failure> {
        let owner_id = uuid::Uuid::new_v4().to_string();
        let lease = WorkflowLeaseRequest {
            run_id: &self.id,
            owner_id: &owner_id,
            lease_ttl_ms: None,
            force: false,
            back_off: false,
        };
        let job = &self;
        match with_workflow_run_lease(&self.storage.pool, lease, async move |fence| {
            job.execute(OwnedWriteFence::new(fence), admitted).await
        })
        .await
        {
            Ok(LeasedWorkflowRun::Settled(result)) => result,
            Ok(LeasedWorkflowRun::Contended(_)) => Err(CONFLICT),
            Err(_) => Err(STORE_ERROR),
        }
    }
}

fn visible(mut run: Value) -> Value {
    if let Some(fields) = run.as_object_mut() {
        for key in [
            MARKER,
            "serializedStepGraph",
            "requestContext",
            "value",
            "context",
        ] {
            fields.remove(key);
        }
    }
    run
}
type Worker = tokio::task::JoinHandle<Result<Value, Failure>>;
async fn finish(worker: Worker) -> Result<Value, Failure> {
    worker.await.map_err(|_| STORE_ERROR)?
}
fn live(
    id: String,
    legacy: bool,
    headers: &HeaderMap,
    completion: impl std::future::Future<Output = Result<Value, Failure>> + Send + 'static,
) -> Response {
    use futures_util::{StreamExt, stream as futures};
    let start = stream::events(WORKFLOW, &id, &json!({"status":"running"}), legacy);
    let first = futures::iter([Ok::<_, std::io::Error>(stream::frame(&start))]);
    let rest = futures::once(async move {
        let run = completion
            .await
            .map_err(|error| std::io::Error::other(error.1))?;
        let events = stream::events(WORKFLOW, &id, &run, legacy);
        Ok(stream::frame(&events[1..]))
    });
    stream::respond(Body::from_stream(first.chain(rest)), headers)
}
async fn observe(
    pool: PgPool,
    id: String,
    owner: String,
    legacy: bool,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let run = read(&pool, &id, &owner).await?.ok_or(MISSING)?;
    if !run[MARKER].is_string() {
        return Err(MISSING);
    }
    if run["status"] != "running" {
        return Ok(stream::respond_run(WORKFLOW, &id, &run, legacy, headers));
    }
    Ok(live(id.clone(), legacy, headers, async move {
        tokio::time::timeout(Duration::from_secs(160),async {
            let mut backoff=Duration::from_millis(50);
            loop {
                tokio::time::sleep(backoff).await;
                let status=sqlx::query_scalar::<_,String>("SELECT status FROM public.mastra_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND \"resourceId\"=$3").bind(WORKFLOW).bind(&id).bind(&owner).fetch_optional(&pool).await.map_err(|_|STORE_ERROR)?.ok_or(MISSING)?;
                if status!="running" {return read(&pool,&id,&owner).await?.ok_or(MISSING);}
                backoff=(backoff*2).min(Duration::from_millis(750));
            }
        }).await.map_err(|_|STORE_ERROR)?
    }))
}
pub(super) async fn handle(
    storage: ProjectReads,
    request: Request,
    bytes: &[u8],
    route: &str,
) -> Response {
    let headers = request.headers().clone();
    let Ok(auth) = resolve_request_auth(&request) else {
        return Failure(StatusCode::UNAUTHORIZED, "unauthorized").response(&headers);
    };
    let mut ids = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .filter(|(key, _)| key == "runId")
        .map(|(_, id)| id.into_owned());
    let id = match ids.next() {
        Some(id) if !id.is_empty() && id.len() <= 200 => id,
        None if route == "start-async" => uuid::Uuid::new_v4().to_string(),
        _ => return native_json(StatusCode::BAD_REQUEST, invalid_query("runId"), &headers),
    };
    if ids.next().is_some() {
        return native_json(StatusCode::BAD_REQUEST, duplicate_run_id_issue(), &headers);
    }
    if route.starts_with("observe") {
        return observe(
            storage.pool,
            id,
            auth.user_id,
            route.ends_with("legacy"),
            &headers,
        )
        .await
        .unwrap_or_else(|e| e.response(&headers));
    }
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(bytes) else {
        return Failure(StatusCode::BAD_REQUEST, "Invalid request body").response(&headers);
    };
    let context = body.remove("requestContext").unwrap_or_else(|| json!({}));
    if !context.is_object() {
        return Failure(StatusCode::BAD_REQUEST, "Invalid requestContext").response(&headers);
    }
    let operation = if route.starts_with("resume") {
        Operation::Resume
    } else if route == "start" {
        Operation::Start
    } else {
        Operation::Create
    };
    let field = if operation == Operation::Resume {
        "resumeData"
    } else {
        "inputData"
    };
    let Some(data @ Value::Object(_)) = body.remove(field) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            super::invalid_body(&[field]),
            &headers,
        );
    };
    let Some(Project(root)) = Project::configured(request.extensions()) else {
        return Failure(
            StatusCode::BAD_REQUEST,
            "Workflow builder project root is not configured",
        )
        .response(&headers);
    };
    let Ok(root) = planning::canonical_root(&root) else {
        return Failure(
            StatusCode::BAD_REQUEST,
            "Invalid workflow builder project root",
        )
        .response(&headers);
    };
    if operation != Operation::Resume
        && let Err(error) = planning::validate_input(&data, &root)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":error.to_string()}),
            &headers,
        );
    }
    let (parts, _) = request.into_parts();
    let job = Job {
        storage,
        readiness: parts.extensions.get().cloned().unwrap_or_default(),
        extensions: parts.extensions,
        headers: parts.headers,
        id: id.clone(),
        owner: auth.user_id,
        context,
        data,
        resume_step: body.remove("step"),
        root,
        operation,
    };
    let (tx, rx) = oneshot::channel();
    let worker = tokio::spawn(job.run(tx));
    if rx.await.is_ok() {
        match route {
            "start" => {
                return native_json(
                    StatusCode::OK,
                    json!({"message":"Workflow run started"}),
                    &headers,
                );
            }
            "resume" => {
                return native_json(
                    StatusCode::OK,
                    json!({"message":"Workflow run resumed"}),
                    &headers,
                );
            }
            "resume-no-wait" => return native_json(StatusCode::OK, json!({"runId":id}), &headers),
            "stream" | "stream-legacy" | "resume-stream" => {
                return live(id, route == "stream-legacy", &headers, finish(worker));
            }
            _ => {}
        }
    }
    match finish(worker).await {
        Ok(run) => native_json(StatusCode::OK, visible(run), &headers),
        Err(error) => error.response(&headers),
    }
}
