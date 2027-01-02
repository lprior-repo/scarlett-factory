use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum Reply {
    Text(String),
    Tool { name: String, arguments: Value },
    Status(u16),
    Cut(String),
    Stall(String),
}

impl Reply {
    pub fn text(text: &str) -> Self {
        Self::Text(text.to_owned())
    }

    pub fn tool(name: &str, arguments: Value) -> Self {
        Self::Tool {
            name: name.to_owned(),
            arguments,
        }
    }
}

#[derive(Default)]
struct Script {
    replies: VecDeque<Reply>,
    requests: Vec<Value>,
    closed: Arc<AtomicUsize>,
}

struct CloseGuard(Arc<AtomicUsize>);

impl Drop for CloseGuard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct Provider {
    script: Arc<Mutex<Script>>,
    base: String,
    task: Arc<tokio::task::JoinHandle<()>>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        if Arc::strong_count(&self.task) == 1 {
            self.task.abort();
        }
    }
}

const FALLBACK: &str = "scripted reply";

impl Provider {
    pub async fn start() -> anyhow::Result<Self> {
        let script = Arc::new(Mutex::new(Script::default()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = Router::new()
            .route("/v1/chat/completions", post(complete))
            .route("/v1/models", get(models))
            .with_state(script.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            script,
            base: format!("http://127.0.0.1:{port}/v1"),
            task: Arc::new(task),
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn script(&self, replies: impl IntoIterator<Item = Reply>) {
        self.script
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replies
            .extend(replies);
    }

    pub fn requests(&self) -> Vec<Value> {
        self.script
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .clone()
    }

    pub fn closed_streams(&self) -> usize {
        self.script
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
            .load(Ordering::SeqCst)
    }

    pub fn pending(&self) -> usize {
        self.script
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replies
            .len()
    }
}

async fn models() -> axum::Json<Value> {
    axum::Json(json!({"object":"list","data":[{"id":"scripted","object":"model"}]}))
}

async fn complete(State(script): State<Arc<Mutex<Script>>>, headers: axum::http::HeaderMap, body: axum::Json<Value>) -> Response {
    let request = body.0;
    let streaming = request["stream"].as_bool().unwrap_or(false);
    let metered = headers.get(axum::http::header::AUTHORIZATION).is_some_and(|auth| auth == "Bearer journey-metered");
    let (reply, closed) = {
        let mut guard = script.lock().unwrap_or_else(|e| e.into_inner());
        guard.requests.push(request);
        let reply = guard
            .replies
            .pop_front()
            .unwrap_or_else(|| Reply::text(FALLBACK));
        (reply, guard.closed.clone())
    };
    match reply {
        Reply::Status(code) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            axum::Json(json!({"error":{"message":"scripted failure","type":"scripted"}})),
        )
            .into_response(),
        Reply::Cut(_) | Reply::Stall(_) if !streaming => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error":{"message":"scripted failure","type":"scripted"}})),
        )
            .into_response(),
        Reply::Cut(text) => broken(&text, None),
        Reply::Stall(text) => broken(&text, Some(CloseGuard(closed))),
        reply if streaming => stream(&reply, metered),
        reply => {
            let mut value = whole(&reply);
            if metered { value["usage"]["cost"] = json!(0.012345); value["usage"]["buyer_cost_micro"] = json!(12345); }
            axum::Json(value).into_response()
        }
    }
}

fn whole(reply: &Reply) -> Value {
    let (message, finish) = match reply {
        Reply::Text(text) => (json!({"role":"assistant","content":text}), "stop"),
        Reply::Tool { name, arguments } => (
            json!({"role":"assistant","content":null,"tool_calls":[{
                "id":format!("call_{name}"),"type":"function",
                "function":{"name":name,"arguments":arguments.to_string()}}]}),
            "tool_calls",
        ),
        Reply::Status(_) | Reply::Cut(_) | Reply::Stall(_) => {
            (json!({"role":"assistant","content":""}), "stop")
        }
    };
    json!({
        "id":"chatcmpl-scripted","object":"chat.completion","created":0,"model":"scripted",
        "choices":[{"index":0,"message":message,"finish_reason":finish}],
        "usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}
    })
}

fn stream(reply: &Reply, metered: bool) -> Response {
    let chunk = |delta: Value, finish: Value| {
        json!({"id":"chatcmpl-scripted","object":"chat.completion.chunk","created":0,
            "model":"scripted","choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    };
    let mut frames = vec![chunk(json!({"role":"assistant"}), Value::Null)];
    match reply {
        Reply::Text(text) => {
            for word in text.split_inclusive(' ') {
                frames.push(chunk(json!({"content":word}), Value::Null));
            }
            frames.push(chunk(json!({}), json!("stop")));
        }
        Reply::Tool { name, arguments } => {
            frames.push(chunk(
                json!({"tool_calls":[{"index":0,"id":format!("call_{name}"),"type":"function",
                    "function":{"name":name,"arguments":arguments.to_string()}}]}),
                Value::Null,
            ));
            frames.push(chunk(json!({}), json!("tool_calls")));
        }
        Reply::Status(_) | Reply::Cut(_) | Reply::Stall(_) => {}
    }
    let mut usage = json!({"prompt_tokens":11,"completion_tokens":7,"total_tokens":18});
    if metered { usage["cost"] = json!(0.012345); usage["buyer_cost_micro"] = json!(12345); }
    frames.push(json!({"id":"chatcmpl-scripted","object":"chat.completion.chunk","created":0,"model":"scripted","choices":[],"usage":usage}));
    let mut body = String::new();
    for frame in frames {
        body.push_str(&format!("data: {frame}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .unwrap_or_default()
}

fn broken(text: &str, guard: Option<CloseGuard>) -> Response {
    let chunk = |delta: Value| {
        format!(
            "data: {}\n\n",
            json!({"id":"chatcmpl-scripted","object":"chat.completion.chunk","created":0,
                "model":"scripted","choices":[{"index":0,"delta":delta,"finish_reason":null}]})
        )
    };
    let mut head = vec![chunk(json!({"role":"assistant"}))];
    head.extend(text.split_inclusive(' ').map(|word| chunk(json!({"content":word}))));
    let stalls = guard.is_some();
    let body = futures_util::stream::iter(
        head.into_iter()
            .map(|frame| Ok::<_, std::io::Error>(axum::body::Bytes::from(frame))),
    )
    .chain(futures_util::stream::once(async move {
        let _held = guard;
        if stalls {
            std::future::pending::<()>().await;
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "scripted cut",
        ))
    }));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(body))
        .unwrap_or_default()
}
