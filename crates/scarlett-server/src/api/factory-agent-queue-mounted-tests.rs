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

use crate::units::factory_mastra_api_agent_generate::ProviderEndpointOverride;

const RESOURCE: &str = "queue-mounted-resource";
const MODEL: &str = "openai/gpt-4o-mini";
const MODEL_NAME: &str = "gpt-4o-mini";
const KEY: &str = "queue-mounted-provider-key";
const WAIT: Duration = Duration::from_secs(10);
const MESSAGE_PATH: &str = "/api/agents/code-agent/queue-message";
const SIGNAL_PATH: &str = "/api/agents/code-agent/queue-signal";
const CANCEL_PATH: &str = "/api/agents/code-agent/threads/signals/cancel";
const MODEL_PATH: &str = "/api/agents/code-agent/generate";

#[path = "factory-agent-mail-mounted-tests.rs"]
mod mail;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

struct Fixture {
    router: Router,
    pool: PgPool,
    _stop: watch::Sender<bool>,
    _db: ReplayDb,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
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
        _stop: stop,
        _db: db,
    })
}

async fn seed_thread(pool: &PgPool, thread_id: &str, resource_id: &str) -> TestResult {
    scarlett_runtime::pg::mastra_memory::ensure_thread(pool, thread_id, resource_id).await?;
    Ok(())
}

async fn send(router: &Router, path: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    let request = axum::http::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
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
            .await?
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
        let event = json!({"type":"response.completed","response":response});
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {event}\n\n"),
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
async fn mounted_queue_message_wakes_an_idle_memory_thread() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-idle-message";
    seed_thread(&fixture.pool, thread, RESOURCE).await?;
    let mut provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    let message = "Wake this idle thread with the mounted queued message.";

    let (status, response) = send(
        &router,
        MESSAGE_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":thread,
            "message":message,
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
    seed_thread(&fixture.pool, thread, RESOURCE).await?;
    let mut provider = Loopback::start(true).await?;
    let router = provider.router(fixture.router.clone());
    let first_run = "queue-mounted-active-first-run";
    let first_message = "Initial active turn held by the provider barrier.";
    let cancelled_message = "This pending message must be cancelled before release.";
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

    let (status, cancelled_receipt) = send(
        &router,
        MESSAGE_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":thread,
            "message":cancelled_message,
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cancelled_receipt}");
    assert_eq!(cancelled_receipt["accepted"], true, "{cancelled_receipt}");
    let cancelled_run = cancelled_receipt["runId"].as_str().ok_or_else(|| {
        std::io::Error::other(format!("queue receipt omitted runId: {cancelled_receipt}"))
    })?;
    assert_ne!(cancelled_run, first_run, "{cancelled_receipt}");
    let cancelled_id = cancelled_receipt
        .pointer("/signal/id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            std::io::Error::other(format!(
                "queue receipt omitted signal id: {cancelled_receipt}"
            ))
        })?;

    let (cancel_status, cancelled) = send(
        &router,
        CANCEL_PATH,
        json!({"resourceId":RESOURCE,"threadId":thread,"signalIds":[cancelled_id]}),
    )
    .await?;
    assert_eq!(cancel_status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled, json!({"cancelledSignalIds":[cancelled_id]}));
    let (repeat_status, repeated) = send(
        &router,
        CANCEL_PATH,
        json!({"resourceId":RESOURCE,"threadId":thread,"signalIds":[cancelled_id]}),
    )
    .await?;
    assert_eq!(repeat_status, StatusCode::OK, "{repeated}");
    assert_eq!(repeated, json!({"cancelledSignalIds":[]}));

    let (status, queued) = tokio::time::timeout(
        WAIT,
        send(
            &router,
            MESSAGE_PATH,
            json!({
                "resourceId":RESOURCE,
                "threadId":thread,
                "message":queued_message,
                "ifIdle":idle_options()
            }),
        ),
    )
    .await??;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert_eq!(queued["accepted"], true, "{queued}");
    let follow_up_run = queued["runId"]
        .as_str()
        .ok_or_else(|| std::io::Error::other(format!("queue response omitted runId: {queued}")))?;
    assert_ne!(queued["signal"]["id"], cancelled_receipt["signal"]["id"]);
    assert_ne!(follow_up_run, first_run, "{queued}");

    assert!(
        tokio::time::timeout(Duration::from_millis(150), provider.request_rx.recv())
            .await
            .is_err(),
        "a second model request started while the first provider response was held"
    );
    provider.release_first()?;
    let (first_status, first_response) = first_request.join().await?;
    assert_eq!(first_status, StatusCode::OK, "{first_response}");

    let follow_up_request = provider.next_request().await?;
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
        !contains_provider_text(&follow_up_request, cancelled_message),
        "{follow_up_request}"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_queue_signal_preserves_typed_fields_and_model_visible_content() -> TestResult {
    let fixture = fixture().await?;
    let thread = "queue-mounted-idle-signal";
    seed_thread(&fixture.pool, thread, RESOURCE).await?;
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
    seed_thread(
        &fixture.pool,
        "queue-mounted-foreign-thread",
        "other-resource",
    )
    .await?;
    let provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());

    let (status, body) = send(
        &router,
        MESSAGE_PATH,
        json!({
            "resourceId":RESOURCE,
            "threadId":"queue-mounted-foreign-thread",
            "message":"Do not route into a foreign thread.",
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(provider.requests().is_empty());

    let (status, body) = send(
        &router,
        MESSAGE_PATH,
        json!({"resourceId":RESOURCE,"message":"A thread target is required."}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn mounted_queue_rejects_a_missing_agent() -> TestResult {
    let fixture = fixture().await?;
    let provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    let (status, body) = send(
        &router,
        "/api/agents/queue-mounted-missing-agent/queue-message",
        json!({
            "resourceId":RESOURCE,
            "threadId":"queue-mounted-missing-agent-thread",
            "message":"Unknown agents must not execute queued work.",
            "ifIdle":idle_options()
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn abort_interrupts_standalone_stream_and_generate_before_provider_headers() -> TestResult {
    let fixture = fixture().await?;
    for action in ["stream", "generate"] {
        let mut provider = Loopback::start(true).await?;
        let router = provider.router(fixture.router.clone());
        let route = if action == "stream" {
            "/api/agents/workflow-builder/stream"
        } else {
            "/api/agents/workflow-builder/generate"
        };
        let request = send_task(
            &router,
            route,
            json!({"runId":"held/run","messages":"Hold this run","model":MODEL,"activeTools":[]}),
        );
        provider.next_request().await?;
        let (status, body) = send(
            &router,
            "/api/agents/workflow-builder/runs/held%2Frun/abort",
            json!({}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"aborted":true}));
        let (status, body) = request.join().await?;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["runId"], "held/run");
        assert_eq!(body["error"], "Run aborted");
    }
    Ok(())
}

#[tokio::test]
async fn thread_abort_rejects_stale_targets_and_clears_queued_followups() -> TestResult {
    let fixture = fixture().await?;
    let thread = "abort-owned";
    seed_thread(&fixture.pool, thread, "local").await?;
    let mut provider = Loopback::start(true).await?;
    let router = provider.router(fixture.router.clone());
    let request = send_task(
        &router,
        MODEL_PATH,
        json!({"runId":"target","model":MODEL,"messages":[{"role":"user","content":"hold"}],"activeTools":[],"memory":{"thread":thread,"resource":"local"}}),
    );
    provider.next_request().await?;
    let path = "/api/agents/code-agent/threads/abort";
    let (status, body) = send(
        &router,
        path,
        json!({"threadId":thread,"resourceId":"wrong"}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(
        &router,
        path,
        json!({"threadId":thread,"expectedRunId":"stale"}),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status,receipt)=send(&router,MESSAGE_PATH,json!({"threadId":thread,"resourceId":"local","message":"must not run","ifIdle":idle_options()})).await?;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    let (status, body) = send(
        &router,
        path,
        json!({"threadId":thread,"expectedRunId":"target","clearPendingSignals":true}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"aborted":true}));
    assert_eq!(request.join().await?.0, StatusCode::CONFLICT);
    let (status, body) = send(&router, path, json!({"threadId":thread})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"aborted":false}));
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}
