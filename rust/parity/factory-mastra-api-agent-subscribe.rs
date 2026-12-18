#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody, to_bytes};
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use mastra_pg::mastra_memory::{self, Order};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::sync::broadcast;

#[path = "factory-agent-thread-handoff.rs"]
mod handoff;
pub(super) use handoff::{RunTarget, ThreadRunError, ThreadWorkAdmission};
#[path = "factory-agent-thread-inbox.rs"]
mod inbox;
pub(super) use inbox::{FollowUp, active_thread_run, deliver_active_signal};

use super::factory_mastra_api_agents::{
    json_type_name, malformed_json, root_not_expected, root_not_object,
};
use super::{ProjectReads, local_mutation_request, native_json};

const BODY_LIMIT: usize = 4 * 1024 * 1024;
const EVENT_BUS_CAPACITY: usize = 256;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const HEARTBEAT_FRAME: &[u8] = b": heartbeat\n\n";
const DEFAULT_INITIAL_HISTORY_PER_PAGE: i64 = 40;
const MAX_INITIAL_HISTORY_PER_PAGE: i64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ThreadKey {
    storage_instance: usize,
    agent_id: String,
    resource_id: Option<String>,
    thread_id: String,
    standalone: bool,
}

impl ThreadKey {
    fn new(
        storage_instance: usize,
        agent_id: &str,
        resource_id: Option<&str>,
        thread_id: &str,
    ) -> Self {
        Self {
            storage_instance,
            agent_id: agent_id.to_owned(),
            resource_id: resource_id
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            thread_id: thread_id.to_owned(),
            standalone: false,
        }
    }

    fn standalone_run(storage_instance: usize, agent_id: &str, run_id: &str) -> Self {
        Self {
            storage_instance,
            agent_id: agent_id.to_owned(),
            resource_id: None,
            thread_id: run_id.to_owned(),
            standalone: true,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum ThreadEvent {
    Part(Bytes),
    RunStatus {
        run_id: String,
        status: &'static str,
    },
}

pub(super) struct ThreadChannel {
    pub(super) tx: broadcast::Sender<ThreadEvent>,
    pub(super) active_run: Option<ActiveRun>,
    pub(super) next_ticket: u64,
    deferred: VecDeque<handoff::DeferredThreadWork>,
}

pub(super) struct ActiveRun {
    inbox: inbox::Inbox,
    pub(super) run_id: String,
    pub(super) model: String,
    pub(super) epoch: u64,
    pub(super) ticket: Option<u64>,
    pub(super) cancel: tokio::sync::watch::Sender<bool>,
    pub(super) acknowledged: tokio::sync::watch::Receiver<bool>,
}

impl ThreadChannel {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self {
            tx,
            active_run: None,
            next_ticket: 1,
            deferred: VecDeque::new(),
        }
    }
}

static THREAD_HUB: OnceLock<Mutex<HashMap<ThreadKey, ThreadChannel>>> = OnceLock::new();

fn hub() -> &'static Mutex<HashMap<ThreadKey, ThreadChannel>> {
    THREAD_HUB.get_or_init(|| Mutex::new(HashMap::new()))
}

fn subscribe_key(key: &ThreadKey) -> (broadcast::Receiver<ThreadEvent>, Option<String>) {
    let mut guard = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let channel = guard.entry(key.clone()).or_insert_with(ThreadChannel::new);
    (
        channel.tx.subscribe(),
        channel
            .active_run
            .as_ref()
            .map(|active| active.run_id.clone()),
    )
}

fn active_run_id_for(key: &ThreadKey) -> Option<String> {
    let guard = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.get(key).and_then(|channel| {
        channel
            .active_run
            .as_ref()
            .map(|active| active.run_id.clone())
    })
}

fn prune_if_idle(map: &mut HashMap<ThreadKey, ThreadChannel>, key: &ThreadKey) {
    let is_idle = map.get(key).is_some_and(|channel| {
        channel.tx.receiver_count() == 0
            && channel.active_run.is_none()
            && channel.deferred.is_empty()
    });
    if is_idle {
        map.remove(key);
    }
}

pub(super) struct ThreadRunGuard {
    key: ThreadKey,
    run_id: String,
    epoch: u64,
    cancellation: tokio::sync::watch::Receiver<bool>,
    acknowledged: tokio::sync::watch::Sender<bool>,
    finished: bool,
}

impl ThreadRunGuard {
    pub(super) fn scope(&self) -> Option<(&str, &str)> {
        if self.key.standalone {
            return None;
        }
        Some((self.key.resource_id.as_deref()?, &self.key.thread_id))
    }

    pub(super) fn publish_sse_chunk(&self, raw_sse: &str) {
        let sender = {
            let channels = hub()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            channels.get(&self.key).and_then(|channel| {
                channel
                    .active_run
                    .as_ref()
                    .filter(|active| active.run_id == self.run_id && active.epoch == self.epoch)
                    .map(|_| channel.tx.clone())
            })
        };
        let Some(sender) = sender else {
            return;
        };
        for frame in raw_sse.split("\n\n") {
            let trimmed = frame.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(data) = trimmed.strip_prefix("data:")
                && data.trim() == "[DONE]"
            {
                continue;
            }
            let _ = sender.send(ThreadEvent::Part(Bytes::from(format!("{trimmed}\n\n"))));
        }
    }

    pub(super) fn finish(mut self, status: &'static str) {
        self.complete(status);
    }

    fn complete(&mut self, status: &'static str) {
        if self.finished {
            return;
        }
        self.finished = true;
        handoff::complete(&self.key, &self.run_id, self.epoch, status);
        if status == "aborted" && *self.cancellation.borrow() {
            self.acknowledged.send_replace(true);
        }
    }

    pub(super) fn cancelled(&self) -> impl std::future::Future<Output = ()> + use<> {
        let mut rx = self.cancellation.clone();
        async move {
            if rx.wait_for(|cancelled| *cancelled).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

impl Drop for ThreadRunGuard {
    fn drop(&mut self) {
        self.complete("aborted");
    }
}

pub(super) fn storage_instance_id(storage: &ProjectReads) -> usize {
    std::sync::Arc::as_ptr(&storage.sessions) as usize
}

pub(super) async fn abort_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
) -> Result<bool, ThreadRunError> {
    handoff::abort_run(storage_instance, agent_id, run_id).await
}

pub(super) async fn abort_thread(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
    clear_pending: bool,
) -> Result<bool, ThreadRunError> {
    handoff::abort_thread(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
        clear_pending,
    )
    .await
}
pub(super) fn begin_standalone_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        agent_id,
        None,
        run_id,
        run_id,
        model,
        true,
    )
}

pub(super) fn begin_thread_run(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        run_id,
        model,
        false,
    )
}

pub(super) fn reserve_thread_work(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    new_run_id: &str,
    active_run_id_filter: Option<&str>,
    model: Option<&str>,
    signal_id: &str,
) -> Result<ThreadWorkAdmission, ThreadRunError> {
    handoff::reserve_thread_work(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        new_run_id,
        active_run_id_filter,
        model,
        signal_id,
    )
}

pub(super) fn resolve_active_thread_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    resource_filter: Option<&str>,
    thread_filter: Option<&str>,
) -> Result<Option<RunTarget>, ThreadRunError> {
    handoff::resolve_active_thread_run(
        storage_instance,
        agent_id,
        run_id,
        resource_filter,
        thread_filter,
    )
}

pub(super) fn cancel_queued(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    signal_ids: &[String],
) -> Vec<String> {
    handoff::cancel_queued(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        signal_ids,
    )
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    if request.method() != Method::POST {
        return plain_not_found(&headers);
    }
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let Some(agent_id) = parse_path(&path) else {
        return plain_not_found(&headers);
    };
    let body = request.into_body();
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        );
    }
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        );
    };
    if bytes.is_empty() {
        return root_not_expected("undefined", &headers);
    }
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(input) => input,
        Err(error) => return malformed_json(&bytes, &error, &headers),
    };
    let Some(object) = input.as_object() else {
        return root_not_object(&input, &headers);
    };
    let (issues, history_page) = validate_body(object);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let thread_id = object
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let known_agent = super::factory_mastra_api_agents::agent_is_registered(agent_id);
    if !known_agent {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    }
    if thread_id.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"threadId is required"}),
            &headers,
        );
    }
    let resource_id = object
        .get("resourceId")
        .and_then(Value::as_str)
        .filter(|resource_id| !resource_id.is_empty());
    let with_run_status = object
        .get("withRunStatus")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let agent_has_memory = has_memory(agent_id);
    let mut stored_owner: Option<String> = None;
    if agent_has_memory && (resource_id.is_some() || history_page.is_some()) {
        let owner = match sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "resourceId" FROM mastra_threads WHERE id=$1"#,
        )
        .bind(thread_id)
        .fetch_optional(&storage.pool)
        .await
        .map(|row| row.flatten())
        {
            Ok(owner) => owner,
            Err(error) => {
                tracing::warn!(%error, "native agent thread subscribe ownership check failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Failed to read thread ownership"}),
                    &headers,
                );
            }
        };
        if let Some(requested_resource) = resource_id
            && owner
                .as_deref()
                .is_some_and(|owner| !owner.is_empty() && owner != requested_resource)
        {
            return native_json(
                StatusCode::FORBIDDEN,
                json!({"error":"Access denied: thread belongs to a different resource"}),
                &headers,
            );
        }
        stored_owner = owner.filter(|owner| !owner.is_empty());
    }

    let key = ThreadKey::new(
        storage_instance_id(&storage),
        agent_id,
        resource_id,
        thread_id,
    );
    let (rx, _) = subscribe_key(&key);
    let mut initial = VecDeque::new();
    if let Some(per_page) = history_page {
        let history_resource = resource_id.or(stored_owner.as_deref());
        let (messages, has_more) = if agent_has_memory {
            match load_thread_history(&storage.pool, thread_id, history_resource, per_page).await {
                Ok(history) => history,
                Err(error) => {
                    tracing::warn!(%error, "native agent thread subscribe history load failed");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Failed to load thread history"}),
                        &headers,
                    );
                }
            }
        } else {
            (Vec::new(), false)
        };
        let active_run_id = active_run_id_for(&key);
        initial.push_back(encode_sse_json(&json!({
            "type": "thread-history",
            "runId": "",
            "from": "AGENT",
            "payload": {
                "messages": messages,
                "hasMore": has_more,
                "activeRunId": active_run_id,
            }
        })));
    }

    sse_subscription(key, rx, initial, with_run_status, &headers)
}

async fn load_thread_history(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
    per_page: i64,
) -> Result<(Vec<Value>, bool), mastra_memory::MemoryError> {
    let Some(resource_id) = resource_id.filter(|value| !value.is_empty()) else {
        return Ok((Vec::new(), false));
    };
    if !mastra_memory::thread_exists(pool, thread_id, resource_id).await? {
        return Ok((Vec::new(), false));
    }
    let total = mastra_memory::count_messages(pool, thread_id, resource_id).await?;
    let mut messages =
        mastra_memory::list_messages(pool, thread_id, resource_id, 0, per_page, Order::Desc)
            .await?;
    messages.reverse();
    let has_more = total > messages.len() as i64;
    Ok((messages, has_more))
}

fn encode_sse_json(payload: &Value) -> Bytes {
    Bytes::from(format!("data: {payload}\n\n"))
}

struct SubscriptionStreamState {
    key: ThreadKey,
    rx: broadcast::Receiver<ThreadEvent>,
    initial: VecDeque<Bytes>,
    with_run_status: bool,
}

impl Drop for SubscriptionStreamState {
    fn drop(&mut self) {
        let mut guard = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_if_idle(&mut guard, &self.key);
    }
}

fn sse_subscription(
    key: ThreadKey,
    rx: broadcast::Receiver<ThreadEvent>,
    initial: VecDeque<Bytes>,
    with_run_status: bool,
    headers: &HeaderMap,
) -> Response {
    let event_stream = stream::unfold(
        SubscriptionStreamState {
            key,
            rx,
            initial,
            with_run_status,
        },
        |mut state| async move {
            if let Some(frame) = state.initial.pop_front() {
                return Some((Ok::<Bytes, Infallible>(frame), state));
            }
            let deadline = tokio::time::Instant::now() + HEARTBEAT_INTERVAL;
            loop {
                match tokio::time::timeout_at(deadline, state.rx.recv()).await {
                    Ok(Ok(ThreadEvent::Part(frame))) => {
                        return Some((Ok(frame), state));
                    }
                    Ok(Ok(ThreadEvent::RunStatus { run_id, status })) => {
                        if state.with_run_status {
                            let frame = encode_sse_json(&json!({
                                "type": "thread-run-status",
                                "runId": run_id,
                                "from": "AGENT",
                                "payload": { "status": status },
                            }));
                            return Some((Ok(frame), state));
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(skipped))) => {
                        tracing::warn!(
                            skipped,
                            "Closing lagged subscription to allow history refresh"
                        );
                        return None;
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                    Err(_) => {
                        return Some((Ok(Bytes::from_static(HEARTBEAT_FRAME)), state));
                    }
                }
            }
        },
    );
    let body = Body::from_stream(event_stream);
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response.headers_mut().insert(
        header::TRANSFER_ENCODING,
        HeaderValue::from_static("chunked"),
    );
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

fn validate_body(object: &Map<String, Value>) -> (Vec<Value>, Option<i64>) {
    let mut issues = Vec::new();
    match object.get("threadId") {
        Some(Value::String(_)) => {}
        other => issues.push(json!({
            "field": "threadId",
            "message": format!("Invalid input: expected string, received {}", json_type_name(other)),
        })),
    }
    if let Some(value) = object.get("resourceId")
        && !value.is_string()
    {
        issues.push(json!({
            "field": "resourceId",
            "message": format!("Invalid input: expected string, received {}", json_type_name(Some(value))),
        }));
    }
    if let Some(value) = object.get("withRunStatus")
        && !value.is_boolean()
    {
        issues.push(json!({
            "field": "withRunStatus",
            "message": format!("Invalid input: expected boolean, received {}", json_type_name(Some(value))),
        }));
    }
    let history = match initial_history_page(object.get("withInitialHistory")) {
        Ok(page) => page,
        Err(issue) => {
            issues.push(issue);
            None
        }
    };
    (issues, history)
}

fn initial_history_page(value: Option<&Value>) -> Result<Option<i64>, Value> {
    match value {
        None | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(DEFAULT_INITIAL_HISTORY_PER_PAGE)),
        Some(Value::Object(options)) => {
            let Some(per_page) = options.get("perPage") else {
                return Ok(Some(DEFAULT_INITIAL_HISTORY_PER_PAGE));
            };
            per_page.as_i64()
                .filter(|n| (1..=MAX_INITIAL_HISTORY_PER_PAGE).contains(n))
                .map(Some)
                .ok_or_else(|| json!({
                    "field":"withInitialHistory.perPage",
                    "message":format!("Expected an integer from 1 to {MAX_INITIAL_HISTORY_PER_PAGE}")
                }))
        }
        other => Err(
            json!({"field":"withInitialHistory","message":format!("Invalid input: expected boolean or object, received {}",json_type_name(other))}),
        ),
    }
}

fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

fn has_memory(agent_id: &str) -> bool {
    super::factory_mastra_api_agents::registry()
        .get("memoryResolution")
        .and_then(|map| map.get(agent_id))
        .and_then(Value::as_str)
        .is_some_and(|resolution| resolution != "none")
}

fn parse_path(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    (agent_id.find('/').is_none() && action == "threads/subscribe").then_some(agent_id)
}

#[cfg(test)]
#[path = "factory-mastra-api-agent-subscribe-tests.rs"]
mod tests;
