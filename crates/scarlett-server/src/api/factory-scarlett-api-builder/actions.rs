use super::super::{
    ProjectReads, factory_request_auth::resolve_request_auth,
    factory_scarlett_api_workflow_stream as stream,
    factory_scarlett_api_workflows::dynamic::Services, native_json,
};
use super::{
    builder_graph, duplicate_run_id_issue, invalid_query,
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
        RunWriteFence, WorkflowRunCheckpointRequest, lock_workflow_run_checkpoint,
        write_workflow_run_checkpoint, write_workflow_run_checkpoint_in_tx,
    },
    workflow_snapshot_compat::{
        read_v2_workflow_run_detail, read_v2_workflow_run_detail_with_header_owner,
    },
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};
use std::{path::PathBuf, time::Duration};
use tokio::sync::oneshot;
const WORKFLOW: &str = "workflow-builder";
const PLANNING: &str = "planning-and-approval";
const EXECUTE: &str = "task-execution";
const MARKER: &str = "__scarlettNativeWorkflowBuilder";
pub(super) use super::TEMPLATE_OWNER;
const MISSING: Failure = Failure(StatusCode::NOT_FOUND, "Workflow run not found");
const CONFLICT: Failure = Failure(
    StatusCode::CONFLICT,
    "Workflow run is already running or no longer in the requested state",
);
const STORE_ERROR: Failure = Failure(
    StatusCode::INTERNAL_SERVER_ERROR,
    "Error persisting workflow run",
);
const TEMPLATE_UNAVAILABLE: Failure =
    Failure(StatusCode::CONFLICT, "template import is not available");
#[derive(Debug, Clone, Copy)]
struct Failure(StatusCode, &'static str);
impl Failure {
    fn response(self, headers: &HeaderMap) -> Response {
        native_json(self.0, json!({"error":self.1}), headers)
    }
}

pub(super) fn info(action: &str) -> Option<Value> {
    let name = super::action_workflow(action);
    let graph = builder_graph(name)?;
    let mut steps = Map::new();
    fn collect(graph: &Value, steps: &mut Map<String, Value>) {
        if let Some(nodes) = graph.as_array() {
            for node in nodes {
                collect(node, steps);
            }
        }
        if let Some(id) = graph["step"]["id"].as_str() {
            let mut step = graph["step"].clone();
            if let Some(step) = step.as_object_mut() {
                step.remove("canSuspend");
            }
            steps.insert(id.into(), step);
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
                let graph = builder_graph(WORKFLOW).ok_or(STORE_ERROR)?;
                Ok((
                    json!({"runId":self.id,"status":"pending","activePaths":[],"activeStepsPath":{},"waitingPaths":{},"resumeLabels":{},"suspendedPaths":{},"serializedStepGraph":graph,"stepExecutionPath":[],"steps":{}}),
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
        context.insert("scarlett__resourceId".into(), json!(self.owner));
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
            Ok(LeasedWorkflowRun::LostOwnership(Err(failure))) => Err(failure),
            // The run finished after another executor took it over: never report success.
            Ok(LeasedWorkflowRun::LostOwnership(Ok(_)) | LeasedWorkflowRun::Contended(_)) => {
                Err(CONFLICT)
            }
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
    workflow: &'static str,
    id: String,
    older_data: bool,
    headers: &HeaderMap,
    completion: impl std::future::Future<Output = Result<Value, Failure>> + Send + 'static,
) -> Response {
    use futures_util::{StreamExt, stream as futures};
    let start = stream::events(workflow, &id, &json!({"status":"running"}), older_data);
    let first = futures::iter([Ok::<_, std::io::Error>(stream::frame(&start))]);
    let rest = futures::once(async move {
        let run = completion
            .await
            .map_err(|error| std::io::Error::other(error.1))?;
        let events = stream::events(workflow, &id, &run, older_data);
        Ok(stream::frame(&events[1..]))
    });
    stream::respond(Body::from_stream(first.chain(rest)), headers)
}
async fn template_run(pool: &PgPool, id: &str, owner: &str) -> Result<Option<Value>, Failure> {
    let row = read_v2_workflow_run_detail_with_header_owner(
        pool,
        "agent-builder-template",
        id,
        TEMPLATE_OWNER,
        owner,
    )
    .await
    .map_err(|_| STORE_ERROR)?;
    Ok(row.map(|row| {
        let mut snapshot = row.snapshot;
        if let Some(header) = snapshot.as_object_mut() {
            header.shift_remove(TEMPLATE_OWNER);
        }
        snapshot["steps"] = snapshot["context"].take();
        snapshot
    }))
}

async fn fail_template_import(
    pool: &PgPool,
    id: &str,
    owner: &str,
    resource_id: Option<&str>,
    create_if_missing: bool,
) -> Result<Value, Failure> {
    let graph = super::builder_graph("agent-builder-template").ok_or(STORE_ERROR)?;
    let mut tx = pool.begin().await.map_err(|_| STORE_ERROR)?;
    lock_workflow_run_checkpoint(&mut tx, "agent-builder-template", id, None)
        .await
        .map_err(|_| STORE_ERROR)?;
    let existing = sqlx::query(
        "SELECT header, status, \"resourceId\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE",
    )
    .bind("agent-builder-template")
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| STORE_ERROR)?;
    let (mut header, stored_resource, expected_status) = match existing {
        Some(row) => {
            let header = row
                .try_get::<sqlx::types::Json<Value>, _>("header")
                .map_err(|_| STORE_ERROR)?
                .0;
            let owned = match header.get(TEMPLATE_OWNER) {
                None | Some(Value::Null) => owner == "local",
                Some(value) => value.as_str() == Some(owner),
            };
            if !owned {
                tx.commit().await.map_err(|_| STORE_ERROR)?;
                return Err(MISSING);
            }
            let status: String = row.try_get("status").map_err(|_| STORE_ERROR)?;
            if status != "pending" {
                tx.commit().await.map_err(|_| STORE_ERROR)?;
                return Err(
                    if status == "failed" && header["error"] == TEMPLATE_UNAVAILABLE.1 {
                        TEMPLATE_UNAVAILABLE
                    } else {
                        CONFLICT
                    },
                );
            }
            let resource: Option<String> = row.try_get("resourceId").map_err(|_| STORE_ERROR)?;
            (header, resource, Some(vec!["pending".to_owned()]))
        }
        None if create_if_missing => (
            json!({
                "runId": id,
                "activePaths": [],
                "serializedStepGraph": graph,
                "activeStepsPath": {},
                "suspendedPaths": {},
                "resumeLabels": {},
                "waitingPaths": {},
                "timestamp": chrono::Utc::now().timestamp_millis(),
                (TEMPLATE_OWNER): owner
            }),
            None,
            None,
        ),
        None => {
            tx.commit().await.map_err(|_| STORE_ERROR)?;
            return Err(MISSING);
        }
    };
    header["status"] = json!("failed");
    header["error"] = json!(TEMPLATE_UNAVAILABLE.1);
    header["timestamp"] = json!(chrono::Utc::now().timestamp_millis());
    let steps = Map::new();
    let request = WorkflowRunCheckpointRequest {
        workflow_name: "agent-builder-template",
        run_id: id,
        resource_id: stored_resource.as_deref().or(resource_id),
        thread_id: None,
        header: &header,
        steps: &steps,
        state: None,
        state_base: None,
        state_patch: None,
        expected_status: expected_status.as_deref(),
        fence: None,
    };
    if write_workflow_run_checkpoint_in_tx(&mut tx, request)
        .await
        .map_err(|_| STORE_ERROR)?
        .is_none()
    {
        tx.commit().await.map_err(|_| STORE_ERROR)?;
        return Err(CONFLICT);
    }
    tx.commit().await.map_err(|_| STORE_ERROR)?;
    template_run(pool, id, owner).await?.ok_or(MISSING)
}

pub(super) async fn cancel_template_run(
    pool: &PgPool,
    id: &str,
    owner: &str,
    headers: &HeaderMap,
) -> Response {
    let outcome = async {
        let mut tx = pool.begin().await.map_err(|_| ())?;
        lock_workflow_run_checkpoint(&mut tx, "agent-builder-template", id, None)
            .await
            .map_err(|_| ())?;
        let owned = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 AND COALESCE(header ->> $3, 'local') = $4::text)",
        )
        .bind("agent-builder-template")
        .bind(id)
        .bind(TEMPLATE_OWNER)
        .bind(owner)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| ())?;
        if !owned {
            tx.commit().await.map_err(|_| ())?;
            return Ok(None);
        }
        let result = scarlett_runtime::pg::workflow_lifecycle::cancel_v2_workflow_run_in_tx(
            &mut tx,
            "agent-builder-template",
            id,
            scarlett_runtime::pg::workflow_lifecycle::WorkflowRunResourceScope::Unscoped,
        )
        .await
        .map_err(|_| ())?;
        tx.commit().await.map_err(|_| ())?;
        Ok::<_, ()>(Some(result))
    }
    .await;
    match outcome {
        Ok(None)
        | Ok(Some(scarlett_runtime::pg::workflow_lifecycle::CancelV2WorkflowRunOutcome::Missing)) => {
            MISSING.response(headers)
        }
        Ok(Some(
            scarlett_runtime::pg::workflow_lifecycle::CancelV2WorkflowRunOutcome::Canceled
            | scarlett_runtime::pg::workflow_lifecycle::CancelV2WorkflowRunOutcome::Preserved,
        )) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run cancelled"}),
            headers,
        ),
        Err(()) => STORE_ERROR.response(headers),
    }
}

async fn handle_template(
    storage: ProjectReads,
    bytes: &[u8],
    id: &str,
    route: &str,
    owner: &str,
    headers: &HeaderMap,
) -> Response {
    if route.starts_with("observe") {
        let run = match template_run(&storage.pool, id, owner).await {
            Ok(Some(run)) => run,
            Ok(None) => return MISSING.response(headers),
            Err(error) => return error.response(headers),
        };
        if run["status"] != "running" {
            return stream::respond_run("agent-builder-template", id, &run, false, headers);
        }
        let id = id.to_owned();
        let owner = owner.to_owned();
        return live(
            "agent-builder-template",
            id.clone(),
            false,
            headers,
            async move {
                tokio::time::timeout(Duration::from_secs(160), async {
                let mut backoff = Duration::from_millis(50);
                loop {
                    tokio::time::sleep(backoff).await;
                    let status = sqlx::query_scalar::<_, String>(
                        "SELECT status FROM public.scarlett_workflow_runs
                         WHERE workflow_name = 'agent-builder-template' AND run_id = $1 AND COALESCE(header ->> $2, 'local') = $3::text",
                    )
                    .bind(&id)
                    .bind(TEMPLATE_OWNER)
                    .bind(&owner)
                    .fetch_optional(&storage.pool)
                    .await
                    .map_err(|_| STORE_ERROR)?
                    .ok_or(MISSING)?;
                    if status != "running" {
                        return template_run(&storage.pool, &id, &owner)
                            .await?
                            .ok_or(MISSING);
                    }
                    backoff = (backoff * 2).min(Duration::from_millis(750));
                }
            })
            .await
            .map_err(|_| STORE_ERROR)?
            },
        );
    }
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(bytes) else {
        return Failure(StatusCode::BAD_REQUEST, "Invalid request body").response(headers);
    };
    let field = if route.starts_with("resume") {
        "resumeData"
    } else {
        "inputData"
    };
    let Some(Value::Object(_)) = body.remove(field) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            super::invalid_body(field, "expected object"),
            headers,
        );
    };
    if route == "resume" {
        return match template_run(&storage.pool, id, owner).await {
            Ok(Some(run))
                if run["status"] == "suspended"
                    || (run["status"] == "failed" && run["error"] == TEMPLATE_UNAVAILABLE.1) =>
            {
                TEMPLATE_UNAVAILABLE.response(headers)
            }
            Ok(Some(_)) => CONFLICT.response(headers),
            Ok(None) => MISSING.response(headers),
            Err(error) => error.response(headers),
        };
    }
    let create_if_missing = route == "stream";
    match fail_template_import(
        &storage.pool,
        id,
        owner,
        body.get("resourceId").and_then(Value::as_str),
        create_if_missing,
    )
    .await
    {
        Ok(run) if route == "stream" => {
            stream::respond_run("agent-builder-template", id, &run, false, headers)
        }
        Ok(_) => TEMPLATE_UNAVAILABLE.response(headers),
        Err(error) => error.response(headers),
    }
}

async fn observe(
    pool: PgPool,
    id: String,
    owner: String,
    older_data: bool,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let run = read(&pool, &id, &owner).await?.ok_or(MISSING)?;
    if !run[MARKER].is_string() {
        return Err(MISSING);
    }
    if run["status"] != "running" {
        return Ok(stream::respond_run(
            WORKFLOW, &id, &run, older_data, headers,
        ));
    }
    Ok(live(
        WORKFLOW,
        id.clone(),
        older_data,
        headers,
        async move {
            tokio::time::timeout(Duration::from_secs(160),async {
            let mut backoff=Duration::from_millis(50);
            loop {
                tokio::time::sleep(backoff).await;
                let status=sqlx::query_scalar::<_,String>("SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND \"resourceId\"=$3").bind(WORKFLOW).bind(&id).bind(&owner).fetch_optional(&pool).await.map_err(|_|STORE_ERROR)?.ok_or(MISSING)?;
                if status!="running" {return read(&pool,&id,&owner).await?.ok_or(MISSING);}
                backoff=(backoff*2).min(Duration::from_millis(750));
            }
        }).await.map_err(|_|STORE_ERROR)?
        },
    ))
}
pub(super) async fn handle(
    storage: ProjectReads,
    request: Request,
    bytes: &[u8],
    action: &str,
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
        _ => return native_json(StatusCode::BAD_REQUEST, invalid_query("runId"), &headers),
    };
    if ids.next().is_some() {
        return native_json(StatusCode::BAD_REQUEST, duplicate_run_id_issue(), &headers);
    }
    if action == "merge-template" {
        return handle_template(storage, bytes, &id, route, &auth.user_id, &headers).await;
    }
    if route.starts_with("observe") {
        return observe(storage.pool, id, auth.user_id, false, &headers)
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
            super::invalid_body(field, "expected object"),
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
            "stream" => {
                return live(WORKFLOW, id, false, &headers, finish(worker));
            }
            _ => {}
        }
    }
    match finish(worker).await {
        Ok(run) => native_json(StatusCode::OK, visible(run), &headers),
        Err(error) => error.response(&headers),
    }
}
