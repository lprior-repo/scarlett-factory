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

use crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride;

const RESOURCE: &str = "queue-mounted-resource";
const MODEL: &str = "openai/gpt-4o-mini";
const MODEL_NAME: &str = "gpt-4o-mini";
const KEY: &str = "queue-mounted-provider-key";
const WAIT: Duration = Duration::from_secs(10);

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
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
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
    scarlett_runtime::pg::scarlett_memory::ensure_thread(pool, thread_id, resource_id).await?;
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
