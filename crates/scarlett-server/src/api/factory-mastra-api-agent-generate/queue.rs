use std::{future::Future, time::Duration};

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot};

use super::super::{
    factory_agent_queue_input::{self, QueueTarget},
    factory_mastra_api_agent_subscribe::{
        self as runs, ThreadRunError, ThreadRunGuard, ThreadWorkAdmission,
    },
    factory_request_auth::RequestAuth,
    factory_stored_judge_runtime::StoredJudgeConfig,
};
use super::{ProjectReads, ToolPolicy, memory, native_json, stream};

#[path = "signal_route.rs"]
mod signal_route;
use signal_route::Routing;

static WORK: Semaphore = Semaphore::const_new(64);
const TURN_LIMIT: Duration = Duration::from_secs(180);

pub(super) struct Generation {
    pub storage: ProjectReads,
    pub browser: Option<std::sync::Arc<crate::units::browser::Runtime>>,
    pub readiness: std::sync::Arc<super::super::factory_mastra_api_stored_extra::Readiness>,
    pub auth: RequestAuth,
    pub judge: StoredJudgeConfig,
    #[cfg(test)]
    pub endpoint_override: Option<axum::extract::Extension<super::ProviderEndpointOverride>>,
    pub headers: HeaderMap,
    pub agent_id: String,
    pub agent: Value,
    pub stored_model: Option<String>,
    pub tool_policy: ToolPolicy,
    pub input: Value,
    pub run_id: String,
    pub is_stream: bool,
    pub framing: stream::Framing,
    pub resume: Option<super::approval::Cursor>,
}

pub(super) struct Pending {
    routing: Routing,
    target: QueueTarget,
    signal: Value,
}

pub(super) fn decode(
    storage: &ProjectReads,
    agent: &str,
    action: &str,
    input: Value,
    headers: &HeaderMap,
) -> Result<(Value, Option<Pending>), Response> {
    let is_signal = match action {
        "queue-message" | "send-message" => false,
        "queue-signal" | "signals" => true,
        _ => return Ok((input, None)),
    };
    let mut queued = factory_agent_queue_input::parse(Some(input), is_signal)
        .map_err(|(status, body)| native_json(status, body, headers))?;
    let routing = if matches!(action, "send-message" | "signals") {
        signal_route::resolve(storage, agent, &mut queued, headers)?
    } else {
        Routing::Queue
    };
    let (target, input, signal) = queued.into_execution();
    Ok((
        input,
        Some(Pending {
            target,
            signal,
            routing,
        }),
    ))
}

fn rejected(error: ThreadRunError, headers: &HeaderMap) -> Response {
    let (status, message) = match error {
        ThreadRunError::QueueFull => (StatusCode::TOO_MANY_REQUESTS, "Agent queue is full"),
        ThreadRunError::NoActiveRun => (StatusCode::NOT_FOUND, "Active run not found"),
        ThreadRunError::AlreadyActive { .. } => {
            (StatusCode::CONFLICT, "Thread already has an active run")
        }
        ThreadRunError::TargetRunMismatch { .. } | ThreadRunError::AmbiguousRunTarget => (
            StatusCode::CONFLICT,
            "Run does not uniquely match the target thread",
        ),
        ThreadRunError::ReservationCanceled => (StatusCode::CONFLICT, "Queued run was cancelled"),
        ThreadRunError::RunIdentityExhausted => {
            (StatusCode::SERVICE_UNAVAILABLE, "Run admission unavailable")
        }
        ThreadRunError::ModelRequired => (StatusCode::BAD_REQUEST, super::NO_MODEL_ERROR),
        ThreadRunError::RunIdRequired => (StatusCode::BAD_REQUEST, "runId is required"),
        ThreadRunError::DuplicateRunId => (StatusCode::CONFLICT, "Run ID is already in use"),
    };
    native_json(status, json!({"error":message}), headers)
}

pub(super) fn direct(
    storage: &ProjectReads,
    agent: &str,
    input: &Value,
    run_id: &str,
    model: &str,
    headers: &HeaderMap,
) -> Result<ThreadRunGuard, Response> {
    let memory = &input["memory"];
    let instance = runs::storage_instance_id(storage);
    match (memory["resource"].as_str(), memory["thread"].as_str()) {
        (Some(resource), Some(thread)) if !resource.is_empty() && !thread.is_empty() => {
            runs::begin_thread_run(instance, agent, Some(resource), thread, run_id, model)
        }
        _ => runs::begin_standalone_run(instance, agent, run_id, model),
    }
    .map_err(|error| rejected(error, headers))
}

struct Destination {
    resource: String,
    thread: String,
    expected: Option<String>,
}

fn destination(job: &Generation, target: QueueTarget) -> Result<Destination, Response> {
    match target {
        QueueTarget::Thread {
            resource_id,
            thread_id,
        } => Ok(Destination {
            resource: resource_id,
            thread: thread_id,
            expected: None,
        }),
        QueueTarget::Run {
            run_id,
            resource_id,
            thread_id,
        } => {
            let active = runs::resolve_active_thread_run(
                runs::storage_instance_id(&job.storage),
                &job.agent_id,
                &run_id,
                resource_id.as_deref(),
                thread_id.as_deref(),
            )
            .map_err(|error| rejected(error, &job.headers))?
            .ok_or_else(|| rejected(ThreadRunError::NoActiveRun, &job.headers))?;
            let resource = active
                .resource_id
                .ok_or_else(|| rejected(ThreadRunError::NoActiveRun, &job.headers))?;
            Ok(Destination {
                resource,
                thread: active.thread_id,
                expected: Some(run_id),
            })
        }
    }
}

pub(super) struct Scheduled {
    admission: ThreadWorkAdmission,
    receipt: oneshot::Sender<Response>,
    signal: Value,
}

impl Scheduled {
    pub(super) fn start(
        self,
        headers: &HeaderMap,
        run_id: &str,
    ) -> impl Future<Output = Result<(ThreadRunGuard, Value), Response>> + Send + 'static {
        let headers = headers.clone();
        let run_id = run_id.to_owned();
        async move {
            let reply = native_json(
                StatusCode::OK,
                json!({"accepted":true, "runId":run_id, "signal":self.signal}),
                &headers,
            );
            self.receipt
                .send(reply)
                .map_err(|_| rejected(ThreadRunError::ReservationCanceled, &headers))?;
            let guard = match self.admission {
                ThreadWorkAdmission::Immediate(guard) => guard,
                ThreadWorkAdmission::Deferred(reservation) => reservation
                    .wait()
                    .await
                    .map_err(|error| rejected(error, &headers))?,
            };
            Ok((guard, self.signal))
        }
    }
}

async fn check_owner(
    storage: &ProjectReads,
    resource: Option<&str>,
    thread: &str,
    headers: &HeaderMap,
) -> Result<Option<String>, Response> {
    if super::queue_reserved(thread) {
        return Err(native_json(
            StatusCode::CONFLICT,
            json!({"error":super::RESERVED_QUEUE_THREAD_ERROR}),
            headers,
        ));
    }
    match scarlett_runtime::pg::memory_threads::get_thread_by_id(&storage.pool, thread, None).await
    {
        Ok(Some(row)) if resource.is_some_and(|id| id != row.resource_id) => Err(native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"Access denied: thread belongs to a different resource"}),
            headers,
        )),
        Ok(row) => Ok(row.map(|row| row.resource_id)),
        Err(error) => {
            tracing::warn!(%error, "Queued agent thread lookup failed");
            Err(memory::storage_failure(headers))
        }
    }
}

pub(super) async fn cancel(
    storage: &ProjectReads,
    agent_id: &str,
    mut input: Value,
    headers: &HeaderMap,
) -> Response {
    let Some(Value::Array(ids)) = input
        .as_object_mut()
        .and_then(|obj| obj.remove("signalIds"))
    else {
        return super::invalid_request(headers, "signalIds", "Expected an array of signal IDs");
    };
    if !(1..=1000).contains(&ids.len()) {
        return super::invalid_request(
            headers,
            "signalIds",
            "Expected between 1 and 1000 signal IDs",
        );
    }
    let mut signals = Vec::with_capacity(ids.len());
    for (index, id) in ids.into_iter().enumerate() {
        match id {
            Value::String(id) if !id.is_empty() => signals.push(id),
            _ => {
                return super::invalid_request(
                    headers,
                    &format!("signalIds.{index}"),
                    "Expected a nonempty string",
                );
            }
        }
    }
    let Some(thread) = input["threadId"].as_str().filter(|id| !id.is_empty()) else {
        return super::invalid_request(headers, "threadId", "threadId is required");
    };
    let resource = match input.get("resourceId") {
        None => None,
        Some(Value::String(resource)) => Some(resource.as_str()),
        Some(_) => return super::invalid_request(headers, "resourceId", "Expected a string"),
    };
    let owner = match check_owner(storage, resource, thread, headers).await {
        Ok(owner) => owner,
        Err(response) => return response,
    };
    let cancelled = runs::cancel_queued(
        runs::storage_instance_id(storage),
        agent_id,
        resource.or(owner.as_deref()),
        thread,
        &signals,
    );
    native_json(
        StatusCode::OK,
        json!({"cancelledSignalIds":cancelled}),
        headers,
    )
}

pub(super) async fn submit(mut job: Generation, pending: Pending) -> Response {
    let headers = &job.headers;
    let target = match destination(&job, pending.target) {
        Ok(target) => target,
        Err(response) => return response,
    };
    if let Err(response) = check_owner(
        &job.storage,
        Some(&target.resource),
        &target.thread,
        headers,
    )
    .await
    {
        return response;
    }
    let Some(signal_id) = pending.signal["id"].as_str().filter(|id| !id.is_empty()) else {
        return super::invalid_request(headers, "signal.id", "Expected a nonempty signal ID");
    };
    if !matches!(pending.routing, Routing::Wake | Routing::Queue) {
        return signal_route::route(&job, &target, pending.routing, pending.signal).await;
    }
    let Ok(permit) = WORK.try_acquire() else {
        return rejected(ThreadRunError::QueueFull, headers);
    };
    let model = job.input["model"].as_str().or(job.stored_model.as_deref());
    let admission = match runs::reserve_thread_work(
        runs::storage_instance_id(&job.storage),
        &job.agent_id,
        Some(&target.resource),
        &target.thread,
        &job.run_id,
        target.expected.as_deref(),
        model,
        signal_id,
    ) {
        Ok(admission) => admission,
        Err(error) => return rejected(error, headers),
    };
    if matches!(pending.routing, Routing::Wake)
        && matches!(&admission, ThreadWorkAdmission::Deferred(_))
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"Thread became active during admission"}),
            headers,
        );
    }
    if model.is_none()
        && let ThreadWorkAdmission::Deferred(reservation) = &admission
    {
        job.input["model"] = Value::String(reservation.model().to_owned());
    }
    if !job.input["memory"].is_null() && !job.input["memory"].is_object() {
        return super::invalid_request(headers, "memory", "Invalid input");
    }
    job.input["memory"]["thread"] = Value::String(target.thread);
    job.input["memory"]["resource"] = Value::String(target.resource);
    let (receipt, accepted) = oneshot::channel();
    let scheduled = Scheduled {
        admission,
        receipt,
        signal: pending.signal,
    };
    let response_headers = headers.clone();
    let execution = tokio::spawn(async move {
        let _permit = permit;
        match tokio::time::timeout(TURN_LIMIT, super::execute(job, Some(scheduled))).await {
            Ok(response) => {
                if !response.status().is_success() {
                    tracing::warn!(status = %response.status(), "Queued agent generation failed");
                }
                Some(response)
            }
            Err(_) => {
                tracing::warn!("Queued agent generation timed out");
                None
            }
        }
    });
    match accepted.await {
        Ok(receipt) => receipt,
        Err(_) => match execution.await {
            Ok(Some(error)) => error,
            _ => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Agent admission failed"}),
                &response_headers,
            ),
        },
    }
}
