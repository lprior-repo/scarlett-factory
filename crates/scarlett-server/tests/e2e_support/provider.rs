use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum Reply {
    Text(String),
    Tool { name: String, arguments: Value },
    Status(u16),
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

async fn complete(State(script): State<Arc<Mutex<Script>>>, body: axum::Json<Value>) -> Response {
    let request = body.0;
    let streaming = request["stream"].as_bool().unwrap_or(false);
    let reply = {
        let mut guard = script.lock().unwrap_or_else(|e| e.into_inner());
        guard.requests.push(request);
        guard
            .replies
            .pop_front()
            .unwrap_or_else(|| Reply::text(FALLBACK))
    };
    match reply {
        Reply::Status(code) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            axum::Json(json!({"error":{"message":"scripted failure","type":"scripted"}})),
        )
            .into_response(),
        reply if streaming => stream(&reply),
        reply => axum::Json(whole(&reply)).into_response(),
    }
}

fn whole(reply: &Reply) -> Value {
    let (message, finish) = match reply {
        Reply::Text(text) => (json!({"role":"assistant","content":text}), "stop"),
        Reply::Tool { name, arguments } => (
            json!({"role":"assistant","content":null,"tool_calls":[{
                "id":"call_scripted","type":"function",
                "function":{"name":name,"arguments":arguments.to_string()}}]}),
            "tool_calls",
        ),
        Reply::Status(_) => (json!({"role":"assistant","content":""}), "stop"),
    };
    json!({
        "id":"chatcmpl-scripted","object":"chat.completion","created":0,"model":"scripted",
        "choices":[{"index":0,"message":message,"finish_reason":finish}],
        "usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}
    })
}

fn stream(reply: &Reply) -> Response {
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
                json!({"tool_calls":[{"index":0,"id":"call_scripted","type":"function",
                    "function":{"name":name,"arguments":arguments.to_string()}}]}),
                Value::Null,
            ));
            frames.push(chunk(json!({}), json!("tool_calls")));
        }
        Reply::Status(_) => {}
    }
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
