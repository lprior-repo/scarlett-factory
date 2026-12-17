use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use futures_util::stream;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::convert::Infallible;
use tokio::sync::{Semaphore, mpsc};

use super::graph::{Completion, EmitStep, Graph, MAX_STEPS, Options};
use super::super::{
    factory_mastra_api_workflow_stream as wire, factory_mastra_api_workflows::ephemeral_run_exists,
    native_json,
};

static RESUME_SLOTS: Semaphore = Semaphore::const_new(32);

#[derive(Clone, Copy)]
pub(in super::super) enum Route {
    Await,
    Stream,
    NoWait,
    Resume,
}

impl Route {
    pub fn from_path(path: &str) -> Option<Self> {
        match path {
            "resume-async" => Some(Self::Await),
            "resume-stream" => Some(Self::Stream),
            "resume-no-wait" => Some(Self::NoWait),
            "resume" => Some(Self::Resume),
            _ => None,
        }
    }
}

fn options(bytes: &[u8]) -> Result<Options, &'static str> {
    if bytes.is_empty() {
        return Ok(Options::default());
    }
    let Value::Object(mut body) = serde_json::from_slice(bytes).map_err(|_| "root")? else {
        return Err("root");
    };
    let step = match body.remove("step") {
        None => None,
        Some(Value::String(step)) if step.is_empty() => None,
        Some(Value::String(step)) => Some(step.split('.').map(str::to_owned).collect()),
        Some(Value::Array(path)) => Some(
            path.into_iter()
                .map(|part| match part {
                    Value::String(id) => Ok(id),
                    _ => Err("step"),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Some(_) => return Err("step"),
    };
    let request_context = match body.remove("requestContext") {
        None => Default::default(),
        Some(Value::Object(fields)) => fields,
        Some(_) => return Err("requestContext"),
    };
    let per_step = match body.get("perStep") {
        None => false,
        Some(Value::Bool(value)) => *value,
        _ => return Err("perStep"),
    };
    if body
        .get("forEachIndex")
        .is_some_and(|value| value.as_u64().is_none())
    {
        return Err("forEachIndex");
    }
    if body
        .get("tracingOptions")
        .is_some_and(|value| !valid_tracing_options(value))
    {
        return Err("tracingOptions");
    }
    Ok(Options {
        step,
        data: body.remove("resumeData"),
        request_context,
        per_step,
    })
}

fn valid_tracing_options(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| match key.as_str() {
            "rootSpanName" | "traceId" | "parentSpanId" => value.is_string(),
            "metadata" => value.is_object(),
            "nestUnderParent" | "hideInput" | "hideOutput" => value.is_boolean(),
            "requestContextKeys" | "tags" => value
                .as_array()
                .is_some_and(|values| values.iter().all(Value::is_string)),
            _ => true,
        })
    })
}

#[derive(sqlx::FromRow)]
struct Checkpoint {
    snapshot: Value,
    revision: String,
}

struct Run {
    pool: PgPool,
    workflow_id: String,
    run_id: String,
    info: Value,
    checkpoint: Option<Checkpoint>,
}

impl Checkpoint {
    async fn load(pool: &PgPool, workflow_id: &str, run_id: &str) -> Result<Option<Self>, Reject> {
        sqlx::query_as(
            r#"SELECT snapshot, xmin::text AS revision
               FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2"#,
        )
        .bind(workflow_id)
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .map_err(Reject::storage)
    }
}

pub(in super::super) async fn handle(
    route: Route,
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    info: Option<Value>,
    bytes: &[u8],
    headers: &HeaderMap,
) -> Response {
    let options = match options(bytes) {
        Ok(options) => options,
        Err(field) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": field, "message": "Invalid input"}]}),
                headers,
            );
        }
    };
    if run_id.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "runId required to resume workflow"}),
            headers,
        );
    }
    let Some(info) = info else {
        return Reject::WorkflowMissing.response(headers);
    };
    let Ok(permit) = RESUME_SLOTS.try_acquire() else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Too many active workflow resumes"}),
            headers,
        );
    };
    let checkpoint = match Checkpoint::load(pool, workflow_id, run_id).await {
        Ok(Some(checkpoint)) => Some(checkpoint),
        Ok(None) if !matches!(route, Route::Await) && ephemeral_run_exists(workflow_id, run_id) => {
            None
        }
        Ok(None) => return Reject::RunMissing.response(headers),
        Err(reject) => return reject.response(headers),
    };
    let run = Run {
        pool: pool.clone(),
        workflow_id: workflow_id.to_owned(),
        run_id: run_id.to_owned(),
        info,
        checkpoint,
    };
    run.dispatch(route, options, permit, headers).await
}

impl Run {
    async fn dispatch(
        self,
        route: Route,
        options: Options,
        permit: tokio::sync::SemaphorePermit<'static>,
        headers: &HeaderMap,
    ) -> Response {
        if matches!(route, Route::Stream) {
            let (sender, receiver) = mpsc::channel(MAX_STEPS * 2 + 3);
            let events = ResumeEvents {
                cache: wire::begin_resume(&self.workflow_id, &self.run_id),
                sender,
            };
            tokio::spawn(async move {
                let _permit = permit;
                self.stream(options, events).await;
            });
            let stream = stream::unfold(receiver, |mut receiver| async {
                receiver
                    .recv()
                    .await
                    .map(|bytes| (Ok::<Bytes, Infallible>(bytes), receiver))
            });
            return wire::respond(Body::from_stream(stream), headers);
        }
        let ack = match route {
            Route::NoWait => Some(json!({"runId": self.run_id})),
            Route::Resume => Some(json!({"message": "Workflow run resumed"})),
            _ => None,
        };
        let awaited = ack.is_none();
        let task = tokio::spawn(async move {
            let _permit = permit;
            self.execute(options, Delivery::Json { awaited }).await
        });
        if let Some(ack) = ack {
            drop(task);
            return native_json(StatusCode::OK, ack, headers);
        }
        match task.await {
            Ok(Ok(result)) => native_json(StatusCode::OK, result, headers),
            Ok(Err(reject)) => reject.response(headers),
            Err(cause) => {
                tracing::warn!(%cause, "Local workflow resume task failed");
                Reject::Storage.response(headers)
            }
        }
    }

    async fn execute(&self, options: Options, delivery: Delivery<'_>) -> Result<Value, Reject> {
        let result = self.continue_run(options, delivery).await;
        if let Err(reject) = &result {
            tracing::debug!(workflow_id = %self.workflow_id, run_id = %self.run_id, reason = %reject.message(), "Local workflow resume rejected");
        }
        result
    }

    async fn continue_run(
        &self,
        options: Options,
        delivery: Delivery<'_>,
    ) -> Result<Value, Reject> {
        let checkpoint = self.checkpoint.as_ref().ok_or_else(|| {
            Reject::Invalid(format!(
                "No snapshot found for this workflow run: {} {}",
                self.workflow_id, self.run_id
            ))
        })?;
        if checkpoint.snapshot["status"] != "suspended" {
            return Err(Reject::NotSuspended(checkpoint.snapshot["status"].clone()));
        }
        let graph = Graph::resolve(&self.workflow_id, &self.info).map_err(Reject::Invalid)?;
        let plan = graph
            .plan(&checkpoint.snapshot, options)
            .map_err(Reject::Invalid)?;
        let claim = if graph.persists {
            Some(self.claim(checkpoint).await?)
        } else {
            None
        };
        let events = match delivery {
            Delivery::Stream(events) => Some(events),
            Delivery::Json { .. } => None,
        };
        let mut emit = |kind: &str, payload| {
            if let Some(events) = events {
                events.emit(&self.run_id, kind, payload);
            }
        };
        let executed = graph.execute(
            &self.run_id,
            plan,
            events.map(|_| &mut emit as &mut EmitStep<'_>),
        );
        if let Some(claim) = claim {
            let snapshot = executed.snapshot(checkpoint.snapshot.clone());
            if !self.settle(&claim, &snapshot).await? {
                return Err(Reject::ClaimLost);
            }
        }
        match delivery {
            Delivery::Json { awaited: true } => Ok(executed.response()),
            Delivery::Json { awaited: false } => Ok(Value::Null),
            Delivery::Stream(events) => {
                events.finish(&self.run_id, &executed.outcome);
                Ok(Value::Null)
            }
        }
    }

    async fn claim(&self, checkpoint: &Checkpoint) -> Result<String, Reject> {
        sqlx::query_scalar(
            r#"UPDATE mastra_workflow_snapshot
                  SET snapshot = jsonb_set(snapshot, '{status}', '"running"'),
                      "updatedAt" = now() AT TIME ZONE 'UTC', "updatedAtZ" = now()
                WHERE workflow_name = $1 AND run_id = $2
                  AND snapshot->>'status' = 'suspended' AND xmin::text = $3
            RETURNING xmin::text"#,
        )
        .bind(&self.workflow_id)
        .bind(&self.run_id)
        .bind(&checkpoint.revision)
        .fetch_optional(&self.pool)
        .await
        .map_err(Reject::storage)?
        .ok_or(Reject::AlreadyClaimed)
    }

    async fn settle(&self, claim: &str, snapshot: &Value) -> Result<bool, Reject> {
        sqlx::query(
            r#"UPDATE mastra_workflow_snapshot
                  SET snapshot = $3, "updatedAt" = now() AT TIME ZONE 'UTC', "updatedAtZ" = now()
                WHERE workflow_name = $1 AND run_id = $2
                  AND snapshot->>'status' = 'running' AND xmin::text = $4"#,
        )
        .bind(&self.workflow_id)
        .bind(&self.run_id)
        .bind(snapshot)
        .bind(claim)
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(Reject::storage)
    }

    async fn stream(self, options: Options, events: ResumeEvents) {
        events.emit(
            &self.run_id,
            "workflow-start",
            json!({"workflowId": self.workflow_id}),
        );
        if let Err(reject) = self.execute(options, Delivery::Stream(&events)).await {
            events.finish_with_error(&self.workflow_id, &self.run_id, &reject);
        }
    }
}

#[derive(Clone, Copy)]
enum Delivery<'a> {
    Json { awaited: bool },
    Stream(&'a ResumeEvents),
}

struct ResumeEvents {
    cache: Option<wire::ResumeCache>,
    sender: mpsc::Sender<Bytes>,
}

impl ResumeEvents {
    fn emit(&self, run_id: &str, kind: &str, payload: Value) {
        let frame = wire::event_frame(run_id, kind, payload);
        if let Some(cache) = &self.cache {
            cache.record(frame.clone());
        }
        match self.sender.try_send(frame) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
            Err(mpsc::error::TrySendError::Full(_)) => tracing::error!(run_id, "Local resume stream exceeded its frame budget"),
        }
    }

    fn finish_payload(&self, run_id: &str, status: &str, metadata: Value, result: Option<&Value>) {
        let mut payload = json!({
            "workflowStatus": status,
            "metadata": metadata,
            "output": {"usage": {}}
        });
        if let Some(result) = result {
            payload["finalWorkflowResult"] = result.clone();
        }
        self.emit(run_id, "workflow-finish", payload);
    }

    fn finish(&self, run_id: &str, outcome: &Completion) {
        if matches!(outcome, Completion::Paused) {
            self.emit(run_id, "workflow-paused", json!({}));
        }
        let result = match outcome {
            Completion::Success(result) => Some(result),
            _ => None,
        };
        self.finish_payload(run_id, outcome.status(), json!({}), result);
    }

    fn finish_with_error(&self, workflow_id: &str, run_id: &str, reject: &Reject) {
        let metadata = json!({
            "error": reject.stream_error(workflow_id, run_id),
            "errorMessage": reject.message()
        });
        self.finish_payload(run_id, "failed", metadata, None);
    }
}

#[derive(Debug)]
enum Reject {
    WorkflowMissing,
    RunMissing,
    NotSuspended(Value),
    AlreadyClaimed,
    ClaimLost,
    Invalid(String),
    Storage,
}

impl Reject {
    fn storage(cause: sqlx::Error) -> Self {
        tracing::warn!(%cause, "Local workflow resume storage operation failed");
        Self::Storage
    }

    fn message(&self) -> &str {
        match self {
            Self::WorkflowMissing => "Workflow not found",
            Self::RunMissing => "Workflow run not found",
            Self::NotSuspended(_) => "This workflow run was not suspended",
            Self::AlreadyClaimed => "This suspended workflow run was already resumed by another caller",
            Self::ClaimLost => "The workflow run changed before resume could settle it",
            Self::Invalid(message) => message,
            Self::Storage => "Error resuming workflow run",
        }
    }

    fn code(&self) -> Option<&'static str> {
        match self {
            Self::NotSuspended(_) => Some("WORKFLOW_RUN_NOT_SUSPENDED"),
            Self::AlreadyClaimed | Self::ClaimLost => Some("WORKFLOW_RESUME_ALREADY_CLAIMED"),
            _ => None,
        }
    }

    fn stream_error(&self, workflow_id: &str, run_id: &str) -> Value {
        let Some(code) = self.code() else {
            return json!({});
        };
        let mut details = json!({"workflowId": workflow_id, "runId": run_id});
        if let Self::NotSuspended(status) = self {
            details["status"] = status.clone();
        }
        json!({
            "message": self.message(), "code": code, "domain": "MASTRA_WORKFLOW",
            "category": "USER", "details": details,
        })
    }

    fn response(&self, headers: &HeaderMap) -> Response {
        let status = match self {
            Self::WorkflowMissing | Self::RunMissing => StatusCode::NOT_FOUND,
            Self::NotSuspended(_) | Self::AlreadyClaimed | Self::ClaimLost => StatusCode::CONFLICT,
            Self::Invalid(_) | Self::Storage => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let mut body = json!({"error": self.message()});
        if let Some(code) = self.code() {
            body["code"] = json!(code);
        }
        native_json(status, body, headers)
    }
}
