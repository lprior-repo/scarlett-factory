use std::{future::Future, time::Duration};

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot};

use super::super::{
    factory_agent_queue_input::{self, QueueTarget},
    factory_request_auth::RequestAuth,
    factory_scarlett_api_agent_subscribe::{
        self as runs, ThreadRunError, ThreadRunGuard, ThreadWorkAdmission,
    },
    factory_stored_judge_runtime::StoredJudgeConfig,
    parity::mastra::stored_scope::StoredScope,
};
use super::{ProjectReads, ToolPolicy, memory, native_json};
use scarlett_runtime::pg::memory_api::MemoryScope;

#[path = "signal_route.rs"]
mod signal_route;
use signal_route::Routing;

static WORK: Semaphore = Semaphore::const_new(64);
const TURN_LIMIT: Duration = Duration::from_secs(180);

pub(super) struct Generation {
    pub storage: ProjectReads,
    pub browser: Option<std::sync::Arc<crate::units::browser::Runtime>>,
    pub browser_scope: Option<StoredScope>,
    pub auth: RequestAuth,
    pub scope: MemoryScope,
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
    pub resume: Option<super::approval::Cursor>,
}

pub(super) struct Pending {
    routing: Routing,
    target: QueueTarget,
    signal: Value,
    defer: bool,
    expose_signal: bool,
}

pub(super) fn decode(
    storage: &ProjectReads,
    scope: &MemoryScope,
    agent: &str,
    action: &str,
    input: Value,
    headers: &HeaderMap,
) -> Result<(Value, Option<Pending>), Response> {
    if !matches!(
        action,
        "signals" | "send-message" | "queue-message" | "queue-signal"
    ) {
        return Ok((input, None));
    }
    let is_signal = matches!(action, "signals" | "queue-signal");
    let defer = matches!(action, "queue-message" | "queue-signal");
    let parsed = if defer {
        factory_agent_queue_input::parse_queue(Some(input), is_signal)
    } else {
        factory_agent_queue_input::parse(Some(input), is_signal)
    };
    let mut queued = parsed.map_err(|(status, body)| native_json(status, body, headers))?;
    let routing = if defer {
        Routing::Wake
    } else {
        signal_route::resolve(storage, scope, agent, &mut queued, headers)?
    };
    let (target, input, signal) = queued.into_execution();
    Ok((
        input,
        Some(Pending {
            target,
            signal,
            routing,
            defer,
            expose_signal: is_signal,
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

pub(super) async fn direct(
    storage: &ProjectReads,
    scope: &MemoryScope,
    agent: &str,
    input: &Value,
    run_id: &str,
    model: &str,
    headers: &HeaderMap,
) -> Result<ThreadRunGuard, Response> {
    let mut tx = storage
        .pool
        .begin()
        .await
        .map_err(|_| memory::storage_failure(headers))?;
    let guard = direct_in(storage, &mut tx, scope, agent, input, run_id, model, headers).await?;
    tx.commit()
        .await
        .map_err(|_| memory::storage_failure(headers))?;
    Ok(guard)
}

pub(super) async fn direct_in(
    storage: &ProjectReads,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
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
            match scarlett_runtime::pg::memory_api::get_thread_resource_in(
                &mut **tx,
                scope,
                thread,
                resource,
            )
            .await
            {
                Ok(Some(_)) => runs::begin_scoped_thread_run(
                    instance,
                    agent,
                    Some(resource),
                    thread,
                    run_id,
                    model,
                    scope,
                ),
                Ok(None) => {
                    return Err(native_json(
                        StatusCode::NOT_FOUND,
                        json!({"error":"Session not found"}),
                        headers,
                    ));
                }
                Err(_) => return Err(memory::storage_failure(headers)),
            }
        }
        _ => runs::begin_scoped_standalone_run(instance, agent, run_id, model, scope),
    }
    .map_err(|error| rejected(error, headers))
}

struct Destination {
    resource: String,
    thread: String,
    expected: Option<String>,
}

fn destination(
    job: &Generation,
    target: QueueTarget,
    defer: bool,
) -> Result<Destination, Response> {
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
            let active = runs::resolve_scoped_active_thread_run(
                runs::storage_instance_id(&job.storage),
                &job.agent_id,
                &run_id,
                resource_id.as_deref(),
                thread_id.as_deref(),
                &job.scope,
            )
            .map_err(|error| rejected(error, &job.headers))?
            .ok_or_else(|| rejected(ThreadRunError::NoActiveRun, &job.headers))?;
            let resource = active
                .resource_id
                .ok_or_else(|| rejected(ThreadRunError::NoActiveRun, &job.headers))?;
            Ok(Destination {
                resource,
                thread: active.thread_id,
                expected: if defer { None } else { Some(run_id) },
            })
        }
    }
}

pub(super) struct Scheduled {
    admission: ThreadWorkAdmission,
    receipt: oneshot::Sender<Response>,
    signal: Value,
    expose_signal: bool,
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
            let mut body = json!({"accepted":true, "runId":run_id});
            if self.expose_signal {
                body["signal"] = self.signal.clone();
            }
            let reply = native_json(StatusCode::OK, body, &headers);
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
    scope: &MemoryScope,
    resource: &str,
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
    match scarlett_runtime::pg::memory_api::get_thread_resource(
        &storage.pool,
        scope,
        thread,
        resource,
    )
    .await
    {
        Ok(Some(row)) => Ok(row["resourceId"].as_str().map(str::to_owned)),
        Ok(None) => Err(native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            headers,
        )),
        Err(error) => {
            tracing::warn!(%error, "Queued agent thread lookup failed");
            Err(memory::storage_failure(headers))
        }
    }
}

pub(super) async fn submit(mut job: Generation, pending: Pending) -> Response {
    let headers = &job.headers;
    let target = match destination(&job, pending.target, pending.defer) {
        Ok(target) => target,
        Err(response) => return response,
    };
    if let Err(response) = check_owner(
        &job.storage,
        &job.scope,
        &target.resource,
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
    if !matches!(pending.routing, Routing::Wake) {
        return signal_route::route(
            &job,
            &target,
            pending.routing,
            pending.signal,
            pending.expose_signal,
        )
        .await;
    }
    let Ok(permit) = WORK.try_acquire() else {
        return rejected(ThreadRunError::QueueFull, headers);
    };
    let model = job.input["model"].as_str().or(job.stored_model.as_deref());
    let admission = match runs::reserve_scoped_thread_work(
        runs::storage_instance_id(&job.storage),
        &job.agent_id,
        Some(&target.resource),
        &target.thread,
        &job.run_id,
        target.expected.as_deref(),
        model,
        signal_id,
        &job.scope,
    ) {
        Ok(admission) => admission,
        Err(error) => return rejected(error, headers),
    };
    if !pending.defer
        && matches!(pending.routing, Routing::Wake)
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
        expose_signal: pending.expose_signal,
    };
    let response_headers = headers.clone();
    let execution = tokio::spawn(async move {
        let _permit = permit;
        match tokio::time::timeout(TURN_LIMIT, super::execute(job, Some(scheduled), None)).await {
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
