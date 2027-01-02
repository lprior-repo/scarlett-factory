use std::{
    error::Error,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Extension, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Notify, mpsc, oneshot, watch},
    task::JoinHandle,
};
use tower::ServiceExt;
use uuid::Uuid;

use crate::units::agent_generate::ProviderEndpointOverride;

const RESOURCE: &str = "queue-mounted-resource";
const MODEL: &str = "openai/gpt-4o-mini";
const MODEL_NAME: &str = "gpt-4o-mini";
const KEY: &str = "queue-mounted-provider-key";
const WAIT: Duration = Duration::from_secs(10);
const SIGNAL_PATH: &str = "/api/agents/code-agent/signals";
const QUEUE_MESSAGE_PATH: &str = "/api/agents/code-agent/queue-message";
const MODEL_PATH: &str = "/api/agents/code-agent/generate";
const ORG: &str = "local";
const PROJECT: Uuid = Uuid::from_u128(0x0461_0000_0000_4000_8000_0000_0000_0001);

fn scope() -> scarlett_runtime::pg::memory_api::MemoryScope {
    scarlett_runtime::pg::memory_api::MemoryScope::new(ORG, PROJECT)
}

#[path = "agent-mail-mounted-tests.rs"]
mod mail;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

struct Fixture {
    router: Router,
    pool: PgPool,
    url: String,
    _stop: watch::Sender<bool>,
    _db: ReplayDb,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, $2, $2, 'Queue mounted fixture', now(), now())",
    )
    .bind(PROJECT)
    .bind(ORG)
    .execute(&storage.pool)
    .await?;
    let (stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let router = crate::units::router(
        storage.clone(),
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    Ok(Fixture {
        router,
        pool: storage.pool,
        url: db.url(),
        _stop: stop,
        _db: db,
    })
}

async fn seed_thread(fixture: &Fixture, thread_id: &str, resource_id: &str) -> TestResult {
    scarlett_runtime::pg::memory_api::ensure_thread(
        &fixture.pool,
        &scope(),
        thread_id,
        resource_id,
    )
    .await?;
    Ok(())
}

async fn send(router: &Router, path: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4_194_304).await?;
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

struct RequestTask(Option<JoinHandle<TestResult<(StatusCode, Value)>>>);

impl Drop for RequestTask {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

impl RequestTask {
    async fn join(mut self) -> TestResult<(StatusCode, Value)> {
        let mut task = self
            .0
            .take()
            .ok_or_else(|| std::io::Error::other("request task already joined"))?;
        tokio::time::timeout(WAIT, &mut task).await??
    }
}

fn send_task(router: &Router, path: &'static str, body: Value) -> RequestTask {
    let router = router.clone();
    RequestTask(Some(tokio::spawn(async move {
        send(&router, path, body).await
    })))
}

struct ProviderState {
    requests: Arc<Mutex<Vec<Value>>>,
    request_tx: mpsc::UnboundedSender<Value>,
    first_gate: Mutex<Option<oneshot::Receiver<()>>>,
}

pub(crate) struct Loopback {
    base: String,
    requests: Arc<Mutex<Vec<Value>>>,
    request_rx: mpsc::UnboundedReceiver<Value>,
    release_first: Option<oneshot::Sender<()>>,
    server: JoinHandle<()>,
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Loopback {
    pub(super) fn base(&self) -> &str {
        &self.base
    }

    pub(super) fn empty_base(&self) -> String {
        self.base.replace("/v1", "/empty/v1")
    }

    pub(super) fn key(&self) -> &'static str {
        KEY
    }

    pub(super) async fn start(hold_first: bool) -> TestResult<Self> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (request_tx, request_rx) = mpsc::unbounded_channel();
        let (release_first, first_gate) = if hold_first {
            let (release, gate) = oneshot::channel();
            (Some(release), Some(gate))
        } else {
            (None, None)
        };
        let state = Arc::new(ProviderState {
            requests: Arc::clone(&requests),
            request_tx,
            first_gate: Mutex::new(first_gate),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let app = Router::new()
            .route("/v1/responses", post(responses))
            .route("/v1/chat/completions", post(chat_completions))
            .route("/empty/v1/chat/completions", post(empty_completion))
            .with_state(state);
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("loopback provider server");
        });
        Ok(Self {
            base,
            requests,
            request_rx,
            release_first,
            server,
        })
    }

    pub(super) fn router(&self, router: Router) -> Router {
        router.layer(Extension(ProviderEndpointOverride {
            base: self.base.clone(),
            key: KEY.to_owned(),
        }))
    }

    pub(super) fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("provider capture lock").clone()
    }

    pub(super) async fn next_request(&mut self) -> TestResult<Value> {
        tokio::time::timeout(WAIT, self.request_rx.recv())
            .await
            .map_err(|_| std::io::Error::other("timed out waiting for loopback provider request"))?
            .ok_or_else(|| std::io::Error::other("loopback provider request channel closed").into())
    }

    pub(super) fn release_first(&mut self) -> TestResult {
        self.release_first
            .take()
            .ok_or_else(|| std::io::Error::other("first provider response is not held"))?
            .send(())
            .map_err(|_| std::io::Error::other("first provider response receiver closed").into())
    }
}

async fn empty_completion(
    State(state): State<Arc<ProviderState>>,
    Json(body): Json<Value>,
) -> Response {
    state
        .requests
        .lock()
        .expect("provider capture lock")
        .push(body);
    let event = json!({
        "id": "chatcmpl-empty",
        "object": "chat.completion.chunk",
        "model": MODEL,
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 8, "completion_tokens": 3, "total_tokens": 11}
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {event}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

async fn chat_completions(
    State(state): State<Arc<ProviderState>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {KEY}"));
    let (index, gate) = {
        let mut requests = state.requests.lock().expect("provider capture lock");
        let index = requests.len();
        requests.push(body.clone());
        let gate = if index == 0 {
            state.first_gate.lock().expect("provider gate lock").take()
        } else {
            None
        };
        (index, gate)
    };
    let streaming = body["stream"] == true;
    let _ = state.request_tx.send(body);
    if let Some(gate) = gate {
        let _ = gate.await;
    }
    let content = format!("loopback response {index}");
    let response = json!({
        "id": format!("chatcmpl-{index}"),
        "object": "chat.completion",
        "model": MODEL,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 8, "completion_tokens": 3, "total_tokens": 11}
    });
    if streaming {
        let event = json!({
            "id": format!("chatcmpl-{index}"),
            "object": "chat.completion.chunk",
            "model": MODEL,
            "choices": [{"index": 0, "delta": {"content": content}, "finish_reason": null}]
        });
        let final_event = json!({
            "id": format!("chatcmpl-{index}"),
            "object": "chat.completion.chunk",
            "model": MODEL,
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        });
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {event}\n\ndata: {final_event}\n\ndata: [DONE]\n\n"),
        )
            .into_response()
    } else {
        Json(response).into_response()
    }
}

async fn responses(
    State(state): State<Arc<ProviderState>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {KEY}"));
    let (index, gate) = {
        let mut requests = state.requests.lock().expect("provider capture lock");
        let index = requests.len();
        requests.push(body.clone());
        let gate = if index == 0 {
            state.first_gate.lock().expect("provider gate lock").take()
        } else {
            None
        };
        (index, gate)
    };
    let streaming = body["stream"] == true;
    let _ = state.request_tx.send(body);
    if let Some(gate) = gate {
        let _ = gate.await;
    }
    let response = json!({
        "id": format!("queue-response-{index}"),
        "output": [{"type":"message","id":format!("queue-message-{index}"),"role":"assistant",
            "content":[{"type":"output_text","text":format!("loopback response {index}")}]}],
        "status":"completed",
        "usage":{"input_tokens":8,"output_tokens":3,"total_tokens":11}
    });
    if streaming {
        let delta = json!({"type":"response.output_text.delta","item_id":format!("queue-message-{index}"),"output_index":0,"content_index":0,"delta":format!("loopback response {index}")});
        let event = json!({"type":"response.completed","response":response});
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {delta}\n\ndata: {event}\n\n"),
        )
            .into_response()
    } else {
        Json(response).into_response()
    }
}

fn idle_options() -> Value {
    json!({
        "behavior":"wake",
        "streamOptions":{"model":MODEL,"activeTools":[]}
    })
}

fn contains_provider_text(request: &Value, text: &str) -> bool {
    request["input"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item.pointer("/content/0/text")
                .and_then(Value::as_str)
                .is_some_and(|content| content.contains(text))
        })
    })
}

#[tokio::test]
async fn sending_a_message_starts_the_addressed_idle_thread() -> TestResult {
    let fixture = fixture().await?;
    let thread = "direct-idle-message";
    seed_thread(&fixture, thread, RESOURCE).await?;
    let mut provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    use futures_util::StreamExt as _;
    let subscription = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/agents/code-agent/threads/subscribe")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"threadId":thread,"resourceId":RESOURCE}).to_string()))?;
    let response = router.clone().oneshot(subscription).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let message = "Describe the current branch";
    let (status, response) = send(
        &router,
        "/api/agents/code-agent/send-message",
        json!({"threadId":thread,"resourceId":RESOURCE,"message":message,"ifIdle":idle_options()}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let request = provider.next_request().await?;
    assert!(contains_provider_text(&request, message), "{request}");
    assert_eq!(request["model"], MODEL_NAME);
    let run = response["runId"].as_str().ok_or("missing run")?;
    let frame = tokio::time::timeout(WAIT, stream.next()).await.map_err(|_| "timed out waiting for subscribed thread event")?.ok_or("missing event")??;
    let data = std::str::from_utf8(&frame)?.lines().find_map(|line| line.strip_prefix("data: ")).ok_or("missing frame")?;
    let event: Value = serde_json::from_str(data)?;
    assert_eq!(event["runId"], run);
    Ok(())
}
#[tokio::test]
async fn thread_subscription_excludes_other_thread_frames() -> TestResult {
    use futures_util::StreamExt as _;

    let fixture = fixture().await?;
    let selected = "subscription-selected";
    let other = "subscription-other";
    seed_thread(&fixture, selected, RESOURCE).await?;
    seed_thread(&fixture, other, RESOURCE).await?;
    let mut provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/agents/code-agent/threads/subscribe")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"threadId":selected,"resourceId":RESOURCE}).to_string()))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let (status, foreign) = send(&router, "/api/agents/code-agent/send-message",
        json!({"threadId":other,"resourceId":RESOURCE,"message":"other thread message","ifIdle":idle_options()})).await?;
    assert_eq!(status, StatusCode::OK, "{foreign}");
    provider.next_request().await?;
    let (status, own) = send(&router, "/api/agents/code-agent/send-message",
        json!({"threadId":selected,"resourceId":RESOURCE,"message":"selected thread message","ifIdle":idle_options()})).await?;
    assert_eq!(status, StatusCode::OK, "{own}");
    provider.next_request().await?;
    let other_run = foreign["runId"].as_str().ok_or("missing other run")?;
    let own_run = own["runId"].as_str().ok_or("missing selected run")?;
    assert_ne!(own_run, other_run);
    tokio::time::timeout(WAIT, async {
        loop {
            let frame = stream.next().await.ok_or("subscription ended")??;
            for line in std::str::from_utf8(&frame)?.lines() {
                if let Some(data) = line.strip_prefix("data: ") {
                    let event: Value = serde_json::from_str(data)?;
                    assert_ne!(event["runId"].as_str(), Some(other_run), "{event}");
                    if event["runId"].as_str() == Some(own_run) && event["type"] == "finish" {
                        return Ok::<(), Box<dyn Error + Send + Sync>>(());
                    }
                }
            }
        }
    }).await??;
    Ok(())
}

#[tokio::test]
async fn mounted_queue_message_wakes_an_idle_memory_thread() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-idle-message";
    seed_thread(&fixture, thread, RESOURCE).await?;
    let mut provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    let message = "Wake this idle thread with the mounted queued message.";

    let (status, response) = send(
        &router,
        SIGNAL_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":thread,
            "signal":{"type":"user","contents":message},
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["accepted"], true, "{response}");
    assert!(
        response["runId"]
            .as_str()
            .is_some_and(|run_id| !run_id.is_empty()),
        "{response}"
    );

    let request = provider.next_request().await?;
    assert_eq!(request["model"], MODEL_NAME, "{request}");
    assert!(contains_provider_text(&request, message), "{request}");
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn mounted_queue_message_holds_active_run_until_follow_up_is_released() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-active-message";
    seed_thread(&fixture, thread, RESOURCE).await?;
    let mut provider = Loopback::start(true).await?;
    let router = provider.router(fixture.router.clone());
    let first_run = "queue-mounted-active-first-run";
    let first_message = "Initial active turn held by the provider barrier.";
    let discarded_message = "This active-discard signal must not reach the model.";
    let queued_message = "Queued follow-up must wait for the first response.";
    let first_request = send_task(
        &router,
        MODEL_PATH,
        json!({
            "runId":first_run,
            "messages":[{"role":"user","content":first_message}],
            "model":MODEL,
            "activeTools":[],
            "memory":{"resource":RESOURCE,"thread":thread}
        }),
    );
    let held_request = provider.next_request().await?;
    assert!(
        contains_provider_text(&held_request, first_message),
        "{held_request}"
    );
    assert_eq!(provider.requests().len(), 1);

    let (discard_status, discarded_receipt) = send(
        &router,
        SIGNAL_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":thread,
            "signal":{"type":"user","contents":discarded_message},
            "ifActive":{"behavior":"discard"}
        }),
    )
    .await?;
    assert_eq!(discard_status, StatusCode::OK, "{discarded_receipt}");
    assert_eq!(discarded_receipt["accepted"], true, "{discarded_receipt}");

    let (status, queued) = tokio::time::timeout(
        WAIT,
        send(
            &router,
            SIGNAL_PATH,
            json!({
                "resourceId":RESOURCE,
                "threadId":thread,
                "signal":{"type":"user","contents":queued_message},
                "ifIdle":idle_options()
            }),
        ),
    )
    .await??;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert_eq!(queued["accepted"], true, "{queued}");
    assert_eq!(queued["runId"], first_run, "{queued}");
    assert_ne!(queued["signal"]["id"], discarded_receipt["signal"]["id"]);

    assert!(
        tokio::time::timeout(Duration::from_millis(150), provider.request_rx.recv())
            .await
            .is_err(),
        "a second model request started while the first provider response was held"
    );
    provider.release_first()?;
    let follow_up_request = provider.next_request().await?;
    let (first_status, first_response) = first_request.join().await?;
    assert_eq!(first_status, StatusCode::OK, "{first_response}");

    assert_eq!(provider.requests().len(), 2);
    assert_eq!(
        follow_up_request["model"], MODEL_NAME,
        "{follow_up_request}"
    );
    assert!(
        contains_provider_text(&follow_up_request, queued_message),
        "{follow_up_request}"
    );
    assert!(
        !contains_provider_text(&follow_up_request, discarded_message),
        "{follow_up_request}"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_queue_signal_preserves_typed_fields_and_model_visible_content() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-idle-signal";
    seed_thread(&fixture, thread, RESOURCE).await?;
    let mut provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    let contents = "Triage the mounted work item.";
    let metadata = json!({"source":"mounted-queue-test","ticket":"CARD-42"});
    let signal = json!({
        "type":"reactive",
        "tagName":"skill",
        "attributes":{"name":"factory-triage","delivery":"queued"},
        "contents":contents,
        "metadata":metadata
    });

    let (status, response) = send(
        &router,
        SIGNAL_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":thread,
            "signal":signal,
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["accepted"], true, "{response}");
    assert_eq!(response["signal"]["type"], "reactive", "{response}");
    assert_eq!(response["signal"]["tagName"], "skill", "{response}");
    assert_eq!(response["signal"]["contents"], contents, "{response}");
    assert_eq!(
        response["signal"]["attributes"], signal["attributes"],
        "{response}"
    );
    assert_eq!(response["signal"]["metadata"], metadata, "{response}");

    let request = provider.next_request().await?;
    assert_eq!(request["model"], MODEL_NAME, "{request}");
    assert!(
        contains_provider_text(
            &request,
            "<skill delivery=\"queued\" name=\"factory-triage\">Triage the mounted work item.</skill>"
        ),
        "{request}"
    );
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn mounted_queue_rejects_foreign_thread_resource_and_invalid_target() -> TestResult {
    let fixture = fixture().await?;
    seed_thread(&fixture, "queue-mounted-foreign-thread", "other-resource").await?;
    let provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());

    let (status, body) = send(
        &router,
        SIGNAL_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":"queue-mounted-foreign-thread",
            "signal":{"type":"user","contents":"Do not route into a foreign thread."},
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Session not found");
    assert!(provider.requests().is_empty());

    let (status, body) = send(
        &router,
        SIGNAL_PATH,
        json!({
            "resourceId":RESOURCE,
            "signal":{"type":"user","contents":"A thread target is required."}
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn mounted_queue_recovery_redispatches_expired_work() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-recovery-thread";
    seed_thread(&fixture, thread, RESOURCE).await?;
    let mut provider = Loopback::start(true).await?;
    let router = provider.router(fixture.router.clone());
    let first_run = "queue-mounted-recovery-first-run";
    let first_message = "First turn held so the follow-up stays durable.";
    let queued_message = "Recovered follow-up must reach the model after the crash.";
    let first_request = send_task(
        &router,
        MODEL_PATH,
        json!({
            "runId":first_run,
            "messages":[{"role":"user","content":first_message}],
            "model":MODEL,
            "activeTools":[],
            "memory":{"resource":RESOURCE,"thread":thread}
        }),
    );
    let held_request = provider.next_request().await?;
    assert!(
        contains_provider_text(&held_request, first_message),
        "{held_request}"
    );

    let (status, queued) = tokio::time::timeout(
        WAIT,
        send(
            &router,
            QUEUE_MESSAGE_PATH,
            json!({
                "resourceId":RESOURCE,
                "threadId":thread,
                "message":queued_message,
                "ifIdle":idle_options()
            }),
        ),
    )
    .await.map_err(|_| "timed out waiting for queued recovery admission")??;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert_eq!(queued["accepted"], true, "{queued}");
    let durable_run = queued["runId"]
        .as_str()
        .filter(|run_id| !run_id.is_empty())
        .ok_or_else(|| format!("unexpected durable run id: {queued}"))?
        .to_owned();

    let (org_id, project_id, stored_status): (String, Uuid, String) = sqlx::query_as(
        "SELECT org_id,project_id,status FROM public.scarlett_agent_queue WHERE run_id=$1 AND org_id=$2 AND project_id=$3",
    )
    .bind(&durable_run)
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(org_id, ORG);
    assert_eq!(project_id, PROJECT);
    assert_eq!(stored_status, "running");
    let scope = scope();
    crate::units::agent_generate::expire_agent_queue(&fixture.pool, &scope, &durable_run).await?;
    drop(first_request);
    sqlx::query("UPDATE public.scarlett_agent_thread_leases SET expires_at=now() WHERE org_id=$1 AND project_id=$2 AND thread_id=$3 AND run_id=$4")
        .bind(ORG).bind(PROJECT).bind(thread).bind(first_run).execute(&fixture.pool).await?;
    let crashed = crate::units::agent_controller::test_support::storage_at(&fixture.url);
    let claimed = crate::units::agent_generate::recover_agent_queue_due(
        &crashed,
        Some(Extension(ProviderEndpointOverride {
            base: provider.base().to_owned(),
            key: provider.key().to_owned(),
        })),
    )
    .await?;
    assert_eq!(claimed, 1);

    let recovered = provider.next_request().await?;
    assert!(
        contains_provider_text(&recovered, queued_message),
        "{recovered}"
    );
    assert_eq!(provider.requests().len(), 2);

    let settled = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(status) = crate::units::agent_generate::agent_queue_status(
                &fixture.pool,
                &scope,
                &durable_run,
            )
            .await?
            {
                if status == "done" {
                    return Ok::<_, sqlx::Error>(status);
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await.map_err(|_| "timed out waiting for recovered work to settle")??;
    assert_eq!(settled, "done");
    assert_eq!(
        crate::units::agent_generate::recover_agent_queue_due(&crashed, None).await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn mounted_queue_recovery_rotates_run_id_with_a_suspended_approval() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-recovery-approval-thread";
    seed_thread(&fixture, thread, RESOURCE).await?;
    let mut provider = Loopback::start(true).await?;
    let router = provider.router(fixture.router.clone());
    let first_run = "queue-mounted-recovery-approval-first-run";
    let queued_message = "Recovered approval work needs a fresh run identity.";
    let first_request = send_task(
        &router,
        MODEL_PATH,
        json!({
            "runId":first_run,
            "messages":[{"role":"user","content":"Hold the active turn."}],
            "model":MODEL,
            "activeTools":[],
            "memory":{"resource":RESOURCE,"thread":thread}
        }),
    );
    provider.next_request().await?;
    let (status, queued) = tokio::time::timeout(
        WAIT,
        send(
            &router,
            QUEUE_MESSAGE_PATH,
            json!({
                "resourceId":RESOURCE,
                "threadId":thread,
                "message":queued_message,
                "ifIdle":idle_options()
            }),
        ),
    )
    .await.map_err(|_| "timed out waiting for approval recovery admission")??;
    assert_eq!(status, StatusCode::OK, "{queued}");
    let durable_run = queued["runId"]
        .as_str()
        .filter(|run_id| !run_id.is_empty())
        .ok_or_else(|| format!("unexpected durable run id: {queued}"))?
        .to_owned();
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_snapshot \
         (workflow_name,run_id,\"resourceId\",snapshot,\"createdAt\",\"updatedAt\") \
         VALUES ('native-agent-generate-approval',$1,$2,$3,now(),now())",
    )
    .bind(&durable_run)
    .bind(RESOURCE)
    .bind(json!({
        "owner":ORG,
        "agentId":"code-agent",
        "runId":durable_run,
        "orgId":ORG,
        "projectId":PROJECT.to_string(),
        "status":"suspended"
    }))
    .execute(&fixture.pool)
    .await?;

    crate::units::agent_generate::expire_agent_queue(&fixture.pool, &scope(), &durable_run).await?;
    drop(first_request);
    sqlx::query("UPDATE public.scarlett_agent_thread_leases SET expires_at=now() WHERE org_id=$1 AND project_id=$2 AND thread_id=$3 AND run_id=$4")
        .bind(ORG).bind(PROJECT).bind(thread).bind(first_run).execute(&fixture.pool).await?;
    let crashed = crate::units::agent_controller::test_support::storage_at(&fixture.url);
    let claimed = crate::units::agent_generate::recover_agent_queue_due(
        &crashed,
        Some(Extension(ProviderEndpointOverride {
            base: provider.base().to_owned(),
            key: provider.key().to_owned(),
        })),
    )
    .await?;
    assert_eq!(claimed, 1);

    let recovered = provider.next_request().await?;
    assert!(
        contains_provider_text(&recovered, queued_message),
        "{recovered}"
    );
    let recovered_run = tokio::time::timeout(WAIT, async {
        loop {
            let row: Option<(String, String)> = sqlx::query_as(
                "SELECT run_id,status FROM public.scarlett_agent_queue \
                 WHERE org_id=$1 AND project_id=$2 AND thread_id=$3 AND run_id<>$4",
            )
            .bind(ORG)
            .bind(PROJECT)
            .bind(thread)
            .bind(first_run)
            .fetch_optional(&fixture.pool)
            .await?;
            if let Some((run_id, status)) = row
                && status == "done"
            {
                return Ok::<_, sqlx::Error>(run_id);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await.map_err(|_| "timed out waiting for rotated recovery to settle")??;
    assert_ne!(recovered_run, durable_run);
    assert_eq!(
        crate::units::agent_generate::agent_queue_status(&fixture.pool, &scope(), &durable_run,)
            .await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn mounted_queue_rejects_a_missing_agent() -> TestResult {
    let fixture = fixture().await?;
    let provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    let (status, body) = send(
        &router,
        "/api/agents/queue-mounted-missing-agent/signals",
        json!({
            "resourceId":RESOURCE,
            "threadId":"queue-mounted-missing-agent-thread",
            "signal":{"type":"user","contents":"Unknown agents must not execute queued work."},
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(provider.requests().is_empty());
    Ok(())
}
