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
use uuid::Uuid;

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
    resource_id: Option<String>,
    thread_id: String,
}

impl ThreadKey {
    fn new(resource_id: Option<&str>, thread_id: &str) -> Self {
        Self {
            resource_id: resource_id
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            thread_id: thread_id.to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
enum ThreadEvent {
    Part(Bytes),
    RunStatus {
        run_id: String,
        status: &'static str,
    },
}

struct ActiveRun {
    id: String,
    attempt: Uuid,
}

struct ThreadChannel {
    tx: broadcast::Sender<ThreadEvent>,
    active: Option<ActiveRun>,
}

impl ThreadChannel {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self { tx, active: None }
    }
}

static THREAD_HUB: OnceLock<Mutex<HashMap<ThreadKey, ThreadChannel>>> = OnceLock::new();

fn hub() -> &'static Mutex<HashMap<ThreadKey, ThreadChannel>> {
    THREAD_HUB.get_or_init(|| Mutex::new(HashMap::new()))
}

struct ThreadSubscription {
    // Drop the receiver before checking whether its channel can be pruned.
    rx: broadcast::Receiver<ThreadEvent>,
    _cleanup: SubscriptionCleanup,
}

struct SubscriptionCleanup(ThreadKey);

impl Drop for SubscriptionCleanup {
    fn drop(&mut self) {
        let mut guard = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_if_idle(&mut guard, &self.0);
    }
}

fn subscribe_key(key: &ThreadKey) -> ThreadSubscription {
    let mut guard = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let channel = guard.entry(key.clone()).or_insert_with(ThreadChannel::new);
    ThreadSubscription {
        rx: channel.tx.subscribe(),
        _cleanup: SubscriptionCleanup(key.clone()),
    }
}

fn active_run_id_for(key: &ThreadKey) -> Option<String> {
    let guard = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .get(key)
        .and_then(|channel| channel.active.as_ref())
        .map(|run| run.id.clone())
}

fn prune_if_idle(map: &mut HashMap<ThreadKey, ThreadChannel>, key: &ThreadKey) {
    let is_idle = map
        .get(key)
        .is_some_and(|channel| channel.tx.receiver_count() == 0 && channel.active.is_none());
    if is_idle {
        map.remove(key);
    }
}

pub(super) struct ThreadRunGuard {
    key: ThreadKey,
    attempt: Uuid,
    finished: bool,
}

impl ThreadRunGuard {
    pub(super) fn publish_sse_chunk(&self, raw_sse: &str) {
        let frames = raw_sse.split("\n\n").map(str::trim).filter(|frame| {
            !frame.is_empty()
                && !frame
                    .strip_prefix("data:")
                    .is_some_and(|data| data.trim() == "[DONE]")
        });
        for frame in frames {
            if !self.publish_part(frame) {
                break;
            }
        }
    }

    fn publish_part(&self, frame: &str) -> bool {
        let channels = hub().lock().unwrap_or_else(|error| error.into_inner());
        channels
            .get(&self.key)
            .filter(|channel| self.owns(channel) && channel.tx.receiver_count() != 0)
            .is_some_and(|channel| {
                channel
                    .tx
                    .send(ThreadEvent::Part(Bytes::from(format!("{frame}\n\n"))))
                    .is_ok()
            })
    }

    fn owns(&self, channel: &ThreadChannel) -> bool {
        channel
            .active
            .as_ref()
            .is_some_and(|run| run.attempt == self.attempt)
    }

    pub(super) fn finish(mut self, status: &'static str) {
        self.complete(status);
    }

    fn complete(&mut self, status: &'static str) {
        if self.finished {
            return;
        }
        self.finished = true;
        let mut guard = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(channel) = guard.get_mut(&self.key)
            && self.owns(channel)
            && let Some(run) = channel.active.take()
            && let Err(error) = channel.tx.send(ThreadEvent::RunStatus {
                run_id: run.id,
                status,
            })
        {
            tracing::trace!(%error, "Agent thread completed without a live subscriber");
        }
        prune_if_idle(&mut guard, &self.key);
    }
}

impl Drop for ThreadRunGuard {
    fn drop(&mut self) {
        self.complete("aborted");
    }
}

pub(super) fn begin_thread_run(
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> ThreadRunGuard {
    let key = ThreadKey::new(resource_id, thread_id);
    let attempt = Uuid::new_v4();
    let mut guard = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let channel = guard.entry(key.clone()).or_insert_with(ThreadChannel::new);
    channel.active = Some(ActiveRun {
        id: run_id.to_owned(),
        attempt,
    });
    ThreadRunGuard {
        key,
        attempt,
        finished: false,
    }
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
    let mut issues = validate_body(object);
    let history_page =
        initial_history_page(object.get("withInitialHistory")).unwrap_or_else(|issue| {
            issues.push(issue);
            None
        });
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

    let history_resource = resource_id.or(stored_owner.as_deref());
    let key = ThreadKey::new(resource_id, thread_id);
    let subscription = subscribe_key(&key);
    let mut initial = VecDeque::new();
    if let Some(per_page) = history_page {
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

    sse_subscription(subscription, initial, with_run_status, &headers)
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
    let mut messages =
        mastra_memory::list_messages(pool, thread_id, resource_id, 0, per_page + 1, Order::Desc)
            .await?;
    let limit = usize::try_from(per_page).unwrap_or_default();
    let has_more = messages.len() > limit;
    messages.truncate(limit);
    messages.reverse();
    Ok((messages, has_more))
}

fn encode_sse_json(payload: &Value) -> Bytes {
    Bytes::from(format!("data: {payload}\n\n"))
}

struct SubscriptionStreamState {
    subscription: ThreadSubscription,
    initial: VecDeque<Bytes>,
    with_run_status: bool,
}

fn sse_subscription(
    subscription: ThreadSubscription,
    initial: VecDeque<Bytes>,
    with_run_status: bool,
    headers: &HeaderMap,
) -> Response {
    let event_stream = stream::unfold(
        SubscriptionStreamState {
            subscription,
            initial,
            with_run_status,
        },
        |mut state| async move {
            if let Some(frame) = state.initial.pop_front() {
                return Some((Ok::<Bytes, Infallible>(frame), state));
            }
            let deadline = tokio::time::Instant::now() + HEARTBEAT_INTERVAL;
            loop {
                match tokio::time::timeout_at(deadline, state.subscription.rx.recv()).await {
                    Ok(Ok(ThreadEvent::Part(frame))) => {
                        return Some((Ok(frame), state));
                    }
                    Ok(Ok(ThreadEvent::RunStatus { run_id, status })) => {
                        if state.with_run_status {
                            let frame = encode_sse_json(&json!({
                                "type": "thread-run-status",
                                "runId": run_id,
                                "from": "AGENT",
                                "payload": { "status": if status == "completed" { "success" } else { status } },
                            }));
                            return Some((Ok(frame), state));
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(skipped))) => {
                        tracing::warn!(
                            skipped,
                            "Closing an agent subscription that fell behind; history must be fetched again"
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

fn validate_body(object: &Map<String, Value>) -> Vec<Value> {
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
    issues
}

fn initial_history_page(value: Option<&Value>) -> Result<Option<i64>, Value> {
    match value {
        None | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(DEFAULT_INITIAL_HISTORY_PER_PAGE)),
        Some(Value::Object(options)) => {
            let Some(per_page) = options.get("perPage") else {
                return Ok(Some(DEFAULT_INITIAL_HISTORY_PER_PAGE));
            };
            per_page
                .as_i64()
                .filter(|page| (1..=MAX_INITIAL_HISTORY_PER_PAGE).contains(page))
                .map(Some)
                .ok_or_else(|| json!({
                    "field":"withInitialHistory.perPage",
                    "message":format!("Expected an integer from 1 to {MAX_INITIAL_HISTORY_PER_PAGE}"),
                }))
        }
        other => Err(json!({
            "field": "withInitialHistory",
            "message": format!("Invalid input: expected boolean, received {}", json_type_name(other)),
        })),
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
mod mounted_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn cross_thread_and_cross_resource_isolation() {
        let target_key = ThreadKey::new(Some("res-iso-a"), "thread-iso-1");
        let sibling_thread_key = ThreadKey::new(Some("res-iso-a"), "thread-iso-2");
        let other_resource_key = ThreadKey::new(Some("res-iso-b"), "thread-iso-1");

        let rx_target = subscribe_key(&target_key);
        let rx_sibling = subscribe_key(&sibling_thread_key);
        let rx_other_res = subscribe_key(&other_resource_key);

        let mut target_stream =
            sse_subscription(rx_target, VecDeque::new(), true, &HeaderMap::new())
                .into_body()
                .into_data_stream();
        let mut sibling_stream =
            sse_subscription(rx_sibling, VecDeque::new(), true, &HeaderMap::new())
                .into_body()
                .into_data_stream();
        let mut other_res_stream =
            sse_subscription(rx_other_res, VecDeque::new(), true, &HeaderMap::new())
                .into_body()
                .into_data_stream();

        let guard = begin_thread_run(Some("res-iso-a"), "thread-iso-1", "run-iso-1");
        guard.publish_sse_chunk(
            "data: {\"type\":\"text-delta\",\"runId\":\"run-iso-1\",\"from\":\"AGENT\",\"payload\":{\"id\":\"t1\",\"text\":\"scoped\"}}\n\ndata: [DONE]\n\n",
        );
        guard.finish("completed");

        let first = tokio::time::timeout(Duration::from_secs(2), target_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&first).unwrap(),
            "data: {\"type\":\"text-delta\",\"runId\":\"run-iso-1\",\"from\":\"AGENT\",\"payload\":{\"id\":\"t1\",\"text\":\"scoped\"}}\n\n"
        );

        let second = tokio::time::timeout(Duration::from_secs(2), target_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let status_json: Value = serde_json::from_str(
            std::str::from_utf8(&second)
                .unwrap()
                .strip_prefix("data: ")
                .unwrap()
                .trim(),
        )
        .unwrap();
        assert_eq!(status_json["type"], "thread-run-status");
        assert_eq!(status_json["runId"], "run-iso-1");
        assert_eq!(status_json["from"], "AGENT");
        assert_eq!(status_json["payload"]["status"], "success");

        assert!(
            tokio::time::timeout(Duration::from_millis(50), sibling_stream.next())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), other_res_stream.next())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn suppresses_run_status_when_disabled_and_emits_aborted_on_drop() {
        let key = ThreadKey::new(Some("res-status"), "thread-status-1");
        let rx_quiet = subscribe_key(&key);
        let rx_loud = subscribe_key(&key);

        let mut quiet_stream =
            sse_subscription(rx_quiet, VecDeque::new(), false, &HeaderMap::new())
                .into_body()
                .into_data_stream();
        let mut loud_stream = sse_subscription(rx_loud, VecDeque::new(), true, &HeaderMap::new())
            .into_body()
            .into_data_stream();

        let guard = begin_thread_run(Some("res-status"), "thread-status-1", "run-drop-1");
        assert_eq!(active_run_id_for(&key).as_deref(), Some("run-drop-1"));
        drop(guard);
        assert_eq!(active_run_id_for(&key), None);

        let status = tokio::time::timeout(Duration::from_secs(2), loud_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let parsed: Value = serde_json::from_str(
            std::str::from_utf8(&status)
                .unwrap()
                .strip_prefix("data: ")
                .unwrap()
                .trim(),
        )
        .unwrap();
        assert_eq!(parsed["type"], "thread-run-status");
        assert_eq!(parsed["runId"], "run-drop-1");
        assert_eq!(parsed["payload"]["status"], "aborted");

        assert!(
            tokio::time::timeout(Duration::from_millis(50), quiet_stream.next())
                .await
                .is_err()
        );
    }

    #[test]
    fn validates_required_and_optional_body_fields() {
        let missing = json!({});
        let missing_issues = validate_body(missing.as_object().unwrap());
        assert_eq!(
            missing_issues,
            vec![json!({
                "field": "threadId",
                "message": "Invalid input: expected string, received undefined",
            })]
        );

        let bad_types = json!({
            "threadId": 42,
            "resourceId": false,
            "withRunStatus": "yes",
            "withInitialHistory": 1,
        });
        let mut bad_issues = validate_body(bad_types.as_object().unwrap());
        bad_issues.extend(initial_history_page(bad_types.get("withInitialHistory")).err());
        assert_eq!(
            bad_issues,
            vec![
                json!({
                    "field": "threadId",
                    "message": "Invalid input: expected string, received number",
                }),
                json!({
                    "field": "resourceId",
                    "message": "Invalid input: expected string, received boolean",
                }),
                json!({
                    "field": "withRunStatus",
                    "message": "Invalid input: expected boolean, received string",
                }),
                json!({
                    "field": "withInitialHistory",
                    "message": "Invalid input: expected boolean, received number",
                }),
            ]
        );
    }
}
