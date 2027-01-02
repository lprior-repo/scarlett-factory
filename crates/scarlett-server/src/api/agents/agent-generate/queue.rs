use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot, watch};
use uuid::Uuid;

use super::super::{
    agent_queue_input::{self, QueueTarget},
    request_auth::RequestAuth,
    agent_subscribe::{
        self as runs, ThreadRunError, ThreadRunGuard, ThreadWorkAdmission,
    },
    stored_judge_runtime::StoredJudgeConfig,
    contract::agent_api::stored_scope::StoredScope,
    contract::{ApiPrincipal, PrincipalKind, ProjectScope as VerifiedProjectScope},
};
use super::super::contract::ProjectScope;
use super::{ProjectReads, ToolPolicy, memory, native_json};
use scarlett_runtime::pg::memory_api::MemoryScope;

#[path = "queue_store.rs"]
mod queue_store;
#[path = "signal_route.rs"]
mod signal_route;
#[cfg(test)]
#[path = "queue_admission_tests.rs"]
mod admission_tests;
use signal_route::Routing;

static WORK: Semaphore = Semaphore::const_new(64);
const TURN_LIMIT: Duration = Duration::from_secs(180);
const LEASE_SECONDS: i64 = 200;
const MAX_ATTEMPTS: i32 = 8;
const RECOVERY_LIMIT: i64 = 8;
const RECOVERY_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub(super) struct Recovery {
    pub signal_id: String,
    pub signal: Value,
    pub expose_signal: bool,
    pub resource_id: String,
    pub thread_id: String,
    pub attempt_id: Uuid,
    pub attempts: i32,
}

fn backoff_seconds(attempts: i32) -> i64 {
    (5_i64 << attempts.clamp(0, 6) as u32).min(300)
}

fn retry_settlement(attempts: i32) -> queue_store::Settlement {
    queue_store::Settlement::Retry {
        backoff_seconds: backoff_seconds(attempts),
        exhausted: attempts >= MAX_ATTEMPTS,
    }
}

fn attach_memory(input: &mut Value, thread: &str, resource: &str) -> bool {
    if input.get("memory").is_none_or(Value::is_null) {
        input["memory"] = json!({});
    }
    let Some(memory) = input.get_mut("memory").and_then(Value::as_object_mut) else {
        return false;
    };
    memory.insert("thread".to_owned(), Value::String(thread.to_owned()));
    memory.insert("resource".to_owned(), Value::String(resource.to_owned()));
    true
}

async fn finish_row(
    pool: &sqlx::PgPool,
    scope: &MemoryScope,
    run_id: &str,
    attempt_id: Uuid,
    settlement: Option<queue_store::Settlement>,
) {
    let result = match settlement {
        Some(settlement) => queue_store::settle(pool, scope, run_id, attempt_id, settlement)
            .await
            .map(|_| ()),
        None => queue_store::remove(pool, scope, run_id, attempt_id).await,
    };
    if let Err(error) = result {
        tracing::warn!(%error, %run_id, "Agent queue settlement failed");
    }
}

async fn settle_retry(
    storage: &ProjectReads,
    scope: &MemoryScope,
    run_id: &str,
    attempt_id: Uuid,
    attempts: i32,
) {
    finish_row(
        &storage.pool,
        scope,
        run_id,
        attempt_id,
        Some(retry_settlement(attempts)),
    )
    .await;
}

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
    pub funding_scope: Option<ProjectScope>,
    pub stop_when: Option<super::hooks::StopWhen>,
    pub on_suspended: Option<super::hooks::OnSuspended>,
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
        agent_queue_input::parse_queue(Some(input), is_signal)
    } else {
        agent_queue_input::parse(Some(input), is_signal)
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
    let guard = direct_in(
        storage, &mut tx, scope, agent, input, run_id, model, headers,
    )
    .await?;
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
    let thread = memory["thread"].as_str().or_else(|| memory["thread"]["id"].as_str());
    match (memory["resource"].as_str(), thread) {
        (Some(resource), Some(thread)) if !resource.is_empty() && !thread.is_empty() => {
            if scarlett_runtime::pg::memory_api::get_thread_resource_in(
                &mut **tx, scope, thread, resource,
            )
            .await
            .is_err()
            {
                return Err(memory::storage_failure(headers));
            }
            runs::begin_thread_run_scoped(
                instance,
                (scope.org_id(), scope.project_id()),
                agent,
                Some(resource),
                thread,
                run_id,
                model,
            )
        }
        _ => runs::begin_standalone_run_scoped(
            instance,
            (scope.org_id(), scope.project_id()),
            agent,
            run_id,
            model,
        ),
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
            let active = runs::resolve_active_thread_run_scoped(
                runs::storage_instance_id(&job.storage),
                (job.scope.org_id(), job.scope.project_id()),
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
                expected: if defer { None } else { Some(run_id) },
            })
        }
    }
}

pub(super) struct Scheduled {
    admission: ThreadWorkAdmission,
    attempt_id: Uuid,
    receipt: Option<oneshot::Sender<Response>>,
    started: Option<oneshot::Sender<()>>,
    signal: Value,
    expose_signal: bool,
}

impl Scheduled {
    pub(super) async fn start(
        self,
        pool: &sqlx::PgPool,
        scope: &MemoryScope,
        headers: &HeaderMap,
        run_id: &str,
    ) -> Result<(ThreadRunGuard, Value), Response> {
            let mut body = json!({"accepted":true, "runId":run_id});
            if self.expose_signal {
                body["signal"] = self.signal.clone();
            }
            let reply = native_json(StatusCode::OK, body, &headers);
            if let Some(receipt) = self.receipt {
                receipt
                    .send(reply)
                    .map_err(|_| rejected(ThreadRunError::ReservationCanceled, &headers))?;
            }
            if let Some(started) = self.started {
                let _ = started.send(());
            }
            let guard = match self.admission {
                ThreadWorkAdmission::Immediate(guard) => guard,
                ThreadWorkAdmission::Deferred(reservation) => reservation
                    .wait()
                    .await
                    .map_err(|error| rejected(error, &headers))?,
            };
            match queue_store::activate(pool, scope, run_id, self.attempt_id, LEASE_SECONDS).await {
                Ok(true) => Ok((guard, self.signal)),
                Ok(false) => Err(rejected(ThreadRunError::ReservationCanceled, headers)),
                Err(error) => {
                    tracing::warn!(%error, run_id, "Agent queue activation failed");
                    Err(memory::storage_failure(headers))
                }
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
    let admission = match runs::reserve_thread_work_scoped(
        runs::storage_instance_id(&job.storage),
        (job.scope.org_id(), job.scope.project_id()),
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
    if !attach_memory(&mut job.input, &target.thread, &target.resource) {
        return super::invalid_request(headers, "memory", "Invalid input");
    }
    let attempt_id = Uuid::new_v4();
    let inserted = queue_store::insert(
        &job.storage.pool,
        &queue_store::NewWork {
            scope: &job.scope,
            run_id: &job.run_id,
            agent_id: &job.agent_id,
            owner: &job.auth.user_id,
            resource_id: &target.resource,
            thread_id: &target.thread,
            signal_id,
            signal: &pending.signal,
            input: &job.input,
            expose_signal: pending.expose_signal,
            attempt_id,
            lease_seconds: LEASE_SECONDS,
        },
    )
    .await;
    match inserted {
        Ok(true) => {}
        Ok(false) => return rejected(ThreadRunError::DuplicateRunId, headers),
        Err(error) => {
            tracing::warn!(%error, run_id = %job.run_id, "Agent queue insert failed");
            return memory::storage_failure(headers);
        }
    }
    let (receipt, accepted) = oneshot::channel();
    let (started_tx, mut started_rx) = oneshot::channel();
    let scheduled = Scheduled {
        admission,
        attempt_id,
        receipt: Some(receipt),
        started: Some(started_tx),
        signal: pending.signal,
        expose_signal: pending.expose_signal,
    };
    let pool = job.storage.pool.clone();
    let scope = job.scope.clone();
    let durable_run_id = job.run_id.clone();
    let response_headers = headers.clone();
    let execution = crate::queue_workers::QUEUE.spawn(async move {
        let _permit = permit;
        let outcome = tokio::time::timeout(TURN_LIMIT, execute_detached(job, scheduled)).await;
        let response = match outcome {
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
        };
        let settlement = match (&response, started_rx.try_recv()) {
            (Some(response), Ok(())) if response.status().is_success() => {
                Some(queue_store::Settlement::Done)
            }
            (Some(_), Ok(())) | (None, _) => Some(retry_settlement(1)),
            (Some(_), Err(_)) => None,
        };
        finish_row(&pool, &scope, &durable_run_id, attempt_id, settlement).await;
        response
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

pub(super) async fn recover(mut job: Generation, recovery: Recovery) -> Response {
    let headers = job.headers.clone();
    let attempt_id = recovery.attempt_id;
    let attempts = recovery.attempts;
    let model = job.input["model"].as_str().or(job.stored_model.as_deref());
    let admission = match runs::reserve_thread_work_scoped(
        runs::storage_instance_id(&job.storage),
        (job.scope.org_id(), job.scope.project_id()),
        &job.agent_id,
        Some(&recovery.resource_id),
        &recovery.thread_id,
        &job.run_id,
        None,
        model,
        &recovery.signal_id,
    ) {
        Ok(admission) => admission,
        Err(error) => {
            settle_retry(&job.storage, &job.scope, &job.run_id, attempt_id, attempts).await;
            return rejected(error, &headers);
        }
    };
    if !matches!(admission, ThreadWorkAdmission::Immediate(_)) {
        settle_retry(&job.storage, &job.scope, &job.run_id, attempt_id, attempts).await;
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"Thread already has an active run"}),
            &headers,
        );
    }
    if !attach_memory(&mut job.input, &recovery.thread_id, &recovery.resource_id) {
        settle_retry(&job.storage, &job.scope, &job.run_id, attempt_id, attempts).await;
        return super::invalid_request(&headers, "memory", "Invalid input");
    }
    let Ok(permit) = WORK.try_acquire() else {
        settle_retry(&job.storage, &job.scope, &job.run_id, attempt_id, attempts).await;
        return rejected(ThreadRunError::QueueFull, &headers);
    };
    let (started_tx, mut started_rx) = oneshot::channel();
    let scheduled = Scheduled {
        admission,
        attempt_id,
        receipt: None,
        started: Some(started_tx),
        signal: recovery.signal,
        expose_signal: recovery.expose_signal,
    };
    let pool = job.storage.pool.clone();
    let scope = job.scope.clone();
    let durable_run_id = job.run_id.clone();
    let accepted_run_id = job.run_id.clone();
    crate::queue_workers::QUEUE.spawn(async move {
        let _permit = permit;
        let outcome = tokio::time::timeout(TURN_LIMIT, execute_detached(job, scheduled)).await;
        let response = match outcome {
            Ok(response) => {
                if !response.status().is_success() {
                    tracing::warn!(status = %response.status(), "Recovered agent generation failed");
                }
                Some(response)
            }
            Err(_) => {
                tracing::warn!("Recovered agent generation timed out");
                None
            }
        };
        let settlement = match (&response, started_rx.try_recv()) {
            (Some(response), Ok(())) if response.status().is_success() => {
                queue_store::Settlement::Done
            }
            _ => retry_settlement(attempts),
        };
        finish_row(&pool, &scope, &durable_run_id, attempt_id, Some(settlement)).await;
        Some(())
    });
    native_json(
        StatusCode::ACCEPTED,
        json!({"accepted":true, "runId":accepted_run_id}),
        &headers,
    )
}

async fn execute_detached(mut job: Generation, scheduled: Scheduled) -> Response {
    use futures_util::StreamExt as _;
    job.is_stream = true;
    let pool = job.storage.pool.clone();
    let scope = job.scope.clone();
    let run_id = job.run_id.clone();
    let response = super::execute(job, Some(scheduled), None).await;
    if !response.status().is_success() {
        return response;
    }
    let mut stream = response.into_body().into_data_stream();
    while let Some(frame) = stream.next().await {
        if frame.is_err() {
            return native_json(StatusCode::BAD_GATEWAY, json!({"error":"Agent stream failed"}), &HeaderMap::new());
        }
    }
    match queue_store::terminal_status(&pool, &scope, &run_id).await {
        Ok(Some(status)) if matches!(status.as_str(), "success" | "suspended") => Response::new(Body::empty()),
        Ok(_) => native_json(StatusCode::BAD_GATEWAY, json!({"error":"Agent stream failed"}), &HeaderMap::new()),
        Err(error) => {
            tracing::warn!(%error, "Could not read queued agent stream status");
            memory::storage_failure(&HeaderMap::new())
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct RecoveryDispatch {
    #[cfg(test)]
    pub endpoint_override: Option<axum::extract::Extension<super::ProviderEndpointOverride>>,
}

fn recovered_agent_path(agent_id: &str) -> String {
    let encoded = url::form_urlencoded::byte_serialize(agent_id.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    format!("/api/agents/{encoded}/generate")
}

async fn dispatch_recovered(
    storage: &ProjectReads,
    work: &queue_store::Work,
    dispatch: &RecoveryDispatch,
) -> Response {
    let mut input = work.input.clone();
    let Some(body) = input.as_object_mut() else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Invalid stored agent turn"}),
            &HeaderMap::new(),
        );
    };
    body.insert("runId".to_owned(), Value::String(work.run_id.clone()));
    if !attach_memory(&mut input, &work.thread_id, &work.resource_id) {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Invalid stored agent memory"}),
            &HeaderMap::new(),
        );
    }
    let mut request = match Request::post(recovered_agent_path(&work.agent_id))
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(
            VerifiedProjectScope::HEADER,
            work.scope.project_id().to_string(),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(input.to_string()))
    {
        Ok(request) => request,
        Err(error) => {
            tracing::warn!(%error, "Recovered agent request build failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Agent recovery failed"}),
                &HeaderMap::new(),
            );
        }
    };
    request.extensions_mut().insert(VerifiedProjectScope::new(
        work.scope.org_id().to_owned(),
        work.scope.project_id(),
    ));
    request.extensions_mut().insert(ApiPrincipal::new(
        work.scope.org_id(),
        &work.owner,
        vec![work.scope.project_id()],
        Some(work.scope.project_id()),
        PrincipalKind::Local,
    ));
    request.extensions_mut().insert(StoredScope::new(
        work.scope.org_id(),
        work.scope.project_id(),
        work.owner.clone(),
    ));
    request.extensions_mut().insert(Recovery {
        signal_id: work.signal_id.clone(),
        signal: work.signal.clone(),
        expose_signal: work.expose_signal,
        resource_id: work.resource_id.clone(),
        thread_id: work.thread_id.clone(),
        attempt_id: work.attempt_id,
        attempts: work.attempts,
    });
    #[cfg(test)]
    if let Some(axum::extract::Extension(endpoint)) = dispatch.endpoint_override.clone() {
        request.extensions_mut().insert(endpoint);
    }
    super::dispatch(
        storage.clone(),
        None,
        request,
        None,
        None,
    )
    .await
}

async fn settle_failed(storage: &ProjectReads, work: &queue_store::Work) {
    finish_row(
        &storage.pool,
        &work.scope,
        &work.run_id,
        work.attempt_id,
        Some(retry_settlement(work.attempts)),
    )
    .await;
}

async fn recover_work(
    storage: &ProjectReads,
    mut work: queue_store::Work,
    dispatch: &RecoveryDispatch,
) {
    if work.attempts > MAX_ATTEMPTS {
        settle_failed(storage, &work).await;
        return;
    }
    match queue_store::release_unused_journal(&storage.pool, &work.scope, &work.run_id).await {
        Ok(()) => {}
        Err(error) => {
            tracing::warn!(%error, run_id = %work.run_id, "Agent queue journal release failed");
            settle_failed(storage, &work).await;
            return;
        }
    }
    let journal = match queue_store::journal_present(
        &storage.pool,
        &work.scope,
        &work.owner,
        &work.resource_id,
        &work.run_id,
    )
    .await
    {
        Ok(journal) => journal,
        Err(error) => {
            tracing::warn!(%error, run_id = %work.run_id, "Agent queue journal lookup failed");
            settle_failed(storage, &work).await;
            return;
        }
    };
    match journal {
        Some((true, _)) => {
            finish_row(
                &storage.pool,
                &work.scope,
                &work.run_id,
                work.attempt_id,
                Some(queue_store::Settlement::Done),
            )
            .await;
            return;
        }
        Some((false, true)) => {
            finish_row(
                &storage.pool,
                &work.scope,
                &work.run_id,
                work.attempt_id,
                Some(queue_store::Settlement::Retry { backoff_seconds: 0, exhausted: true }),
            ).await;
            return;
        }
        Some((false, false)) => {
            let next_run_id = Uuid::new_v4().to_string();
            match queue_store::rename(
                &storage.pool,
                &work.scope,
                &work.run_id,
                work.attempt_id,
                &next_run_id,
            )
            .await
            {
                Ok(true) => work.run_id = next_run_id,
                Ok(false) => return,
                Err(error) => {
                    tracing::warn!(%error, run_id = %work.run_id, "Agent queue run id rotation failed");
                    settle_failed(storage, &work).await;
                    return;
                }
            }
        }
        None => {}
    }
    let response = dispatch_recovered(storage, &work, dispatch).await;
    if !response.status().is_success() {
        settle_failed(storage, &work).await;
    }
}

#[cfg(test)]
pub(in crate::units) async fn recover_due(
    storage: &ProjectReads,
    endpoint_override: Option<axum::extract::Extension<super::ProviderEndpointOverride>>,
) -> Result<usize, sqlx::Error> {
    let dispatch = RecoveryDispatch { endpoint_override };
    let works = queue_store::claim(&storage.pool, RECOVERY_LIMIT, LEASE_SECONDS).await?;
    let claimed = works.len();
    for work in works {
        recover_work(storage, work, &dispatch).await;
    }
    Ok(claimed)
}

pub(crate) async fn run_queue_recovery(storage: ProjectReads, mut stop: watch::Receiver<bool>) {
    loop {
        if *stop.borrow() {
            return;
        }
        match queue_store::claim(&storage.pool, RECOVERY_LIMIT, LEASE_SECONDS).await {
            Ok(works) => {
                let dispatch = RecoveryDispatch::default();
                for work in works {
                    if *stop.borrow() || stop.has_changed().is_err() {
                        return;
                    }
                    recover_work(&storage, work, &dispatch).await;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "Agent queue claim failed");
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(RECOVERY_INTERVAL) => {}
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) async fn expire(
    pool: &sqlx::PgPool,
    scope: &MemoryScope,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    queue_store::expire(pool, scope, run_id).await
}

#[cfg(test)]
pub(crate) async fn status(
    pool: &sqlx::PgPool,
    scope: &MemoryScope,
    run_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    queue_store::status(pool, scope, run_id).await
}
