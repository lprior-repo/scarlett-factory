use super::{Lab, witness::Phases};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const PORT: u16 = 11002;
const MODEL: &str = "acceptance-refusal-model";
const REFUSAL_MESSAGE: &str = "Private provider refusal: refusal-detail-canary-9f21";
const PRIVATE_PROMPT: &str = "Private acceptance prompt canary: prompt-detail-5e70";
const SESSION: &str = "refusal-control";
const STREAM: &str = "refusal";
const EVENT_LIMIT: u64 = 1 << 20;
const OBSERVATION_LIMIT: usize = 8;
const TURN_DEADLINE: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// A session without a workspace may only ask the user or submit a plan.
const CONVERSATION_TOOLS: [&str; 2] = ["ask_user", "submit_plan"];

#[derive(Clone, Debug, Default)]
struct Observations {
    model_list_requests: u64,
    inference_requests: u64,
    refusals_served: u64,
    models: Vec<Option<String>>,
    tools: Vec<Option<Vec<String>>>,
}

struct RefusalProvider {
    base_url: String,
    observations: Arc<Mutex<Observations>>,
    shutdown: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<Result<(), std::io::Error>>>,
}

impl RefusalProvider {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, PORT))
            .context("bind private refusal provider")?;
        listener.set_nonblocking(true)?;
        let observations = Arc::new(Mutex::new(Observations::default()));
        let app = Router::new()
            .route("/v1/models", get(list_models))
            .route("/v1/chat/completions", post(refuse_completion))
            .with_state(Arc::clone(&observations));
        let (shutdown, shutdown_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("acceptance-refusal-provider".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                runtime.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener)?;
                    ready_tx.send(()).map_err(|_| {
                        std::io::Error::other("refusal provider startup receiver closed")
                    })?;
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async {
                            let _ = shutdown_rx.await;
                        })
                        .await
                })
            })?;
        let provider = Self {
            base_url: format!("http://127.0.0.1:{PORT}"),
            observations,
            shutdown: Some(shutdown),
            worker: Some(worker),
        };
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .context("private refusal provider startup")?;
        Ok(provider)
    }

    fn stop(mut self) -> Result<Observations> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("private refusal provider panicked"))??;
        }
        self.observations
            .lock()
            .map(|observations| observations.clone())
            .map_err(|_| anyhow::anyhow!("private refusal provider observations unavailable"))
    }
}

impl Drop for RefusalProvider {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn list_models(State(state): State<Arc<Mutex<Observations>>>) -> impl IntoResponse {
    match state.lock() {
        Ok(mut observations) => {
            observations.model_list_requests = observations.model_list_requests.saturating_add(1);
            Json(json!({
                "object": "list",
                "data": [{"id": MODEL, "object": "model", "created": 0, "owned_by": "acceptance"}]
            }))
            .into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn refuse_completion(
    State(state): State<Arc<Mutex<Observations>>>,
    Json(request): Json<Value>,
) -> Response {
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| model.len() <= 256)
        .map(str::to_owned);
    let tools = match request.get("tools") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(tools)) => tools
            .iter()
            .map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
            .collect(),
        Some(_) => None,
    };
    match state.lock() {
        Ok(mut observations) => {
            observations.inference_requests = observations.inference_requests.saturating_add(1);
            observations.refusals_served = observations.refusals_served.saturating_add(1);
            if observations.models.len() < OBSERVATION_LIMIT {
                observations.models.push(model.clone());
                observations.tools.push(tools);
            }
        }
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }

    let chunk = json!({
        "id": "chatcmpl-acceptance-refusal",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": model.as_deref().unwrap_or("unknown"),
        "choices": [{
            "index": 0,
            "delta": {"refusal": REFUSAL_MESSAGE},
            "finish_reason": "content_filter"
        }]
    });
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

fn stream_events(lab: &Lab) -> Result<Vec<Value>> {
    let path = lab.file(&format!("events-{STREAM}"));
    let metadata = fs::metadata(&path).with_context(|| format!("read {STREAM} event stream"))?;
    ensure!(
        metadata.len() <= EVENT_LIMIT,
        "oversized refusal event stream"
    );
    let raw = fs::read_to_string(path)?;
    let completed = raw.rfind('\n').map_or(0, |index| index + 1);
    raw[..completed]
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| serde_json::from_str(data.trim_start()).context("invalid controller event"))
        .collect()
}

fn wait_for_terminal(
    lab: &Lab,
    app: &mut super::ChildGuard,
    stream: &mut super::ChildGuard,
) -> Result<Vec<Value>> {
    let started = Instant::now();
    loop {
        app.alive().context("controller stopped during refusal")?;
        stream
            .alive()
            .context("refusal event stream stopped before terminal event")?;
        let events = stream_events(lab)?;
        if events.iter().any(|event| event["type"] == "agent_end") {
            return Ok(events);
        }
        ensure!(
            started.elapsed() < TURN_DEADLINE,
            "controller did not terminate the refused turn"
        );
        thread::sleep(POLL_INTERVAL);
    }
}

fn no_entries(path: &Path) -> Result<bool> {
    match fs::read_dir(path) {
        Ok(mut entries) => Ok(entries.next().is_none()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn tool_event_count(events: &[Value]) -> usize {
    events
        .iter()
        .filter(|event| {
            event["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("tool_"))
        })
        .count()
}

pub(super) fn exercise(lab: &Lab, execution: &str) -> Result<Value> {
    let mut phases = Phases::new();
    let _database = lab.database().context("private refusal database startup")?;
    let provider = RefusalProvider::start()?;
    phases.mark("setup_ms");

    let models = lab
        .http(PORT, "/v1/models", None)
        .context("private model listing")?;
    let listed = models["data"]
        .as_array()
        .context("model list has no data")?;
    ensure!(listed.len() == 1, "private model list is ambiguous");
    let model = listed[0]["id"]
        .as_str()
        .filter(|model| !model.is_empty())
        .context("private model list has no model ID")?;
    ensure!(model == MODEL, "unexpected private model listing");
    let app = lab.app(
        4218,
        &provider.base_url,
        model,
        "This acceptance fixture refuses every inference request.",
    )?;
    phases.mark("model_ms");

    let control = "/api/agent-controller/code/sessions";
    let created = lab.http(
        4218,
        control,
        Some(&json!({"sessionId": SESSION, "resourceId": "local", "threadId": SESSION})),
    )?;
    ensure!(
        created["sessionId"] == SESSION && created["threadId"] == SESSION,
        "native controller did not bind the refusal session"
    );
    let stream = lab.stream_as(4218, SESSION, STREAM)?;
    phases.mark("provider_ms");

    let submitted = lab.http(
        4218,
        &format!("{control}/{SESSION}/messages"),
        Some(&json!({"message": PRIVATE_PROMPT, "threadId": SESSION})),
    )?;
    ensure!(
        submitted["ok"] == true,
        "native controller refused message submission"
    );
    let mut app = app;
    let mut stream = stream;
    let events = wait_for_terminal(lab, &mut app, &mut stream)?;
    let transcript = lab.http(
        4218,
        &format!("{control}/{SESSION}/threads/{SESSION}/messages"),
        None,
    )?;
    drop(stream);
    drop(app);
    let observations = provider.stop()?;
    phases.mark("execution_ms");

    ensure!(
        observations.model_list_requests == 1,
        "private model was not listed exactly once"
    );
    ensure!(
        observations.inference_requests == 1
            && observations.refusals_served == 1
            && observations.models.as_slice() == [Some(model.to_owned())],
        "inference did not receive exactly one refusal for the listed model"
    );
    ensure!(
        matches!(observations.tools.as_slice(), [Some(tools)] if *tools == CONVERSATION_TOOLS),
        "native controller offered more than conversation tools to refused inference: {:?}",
        observations.tools
    );

    let refusal_events: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "error")
        .collect();
    ensure!(
        refusal_events.len() == 1 && refusal_events[0]["error"] == "controller turn failed",
        "content-filter refusal did not fail the native controller turn"
    );
    let endings: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "agent_end")
        .collect();
    ensure!(
        endings.len() == 1
            && endings[0]["reason"] == "error"
            && endings[0]["persistedErrorMessageId"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
        "refused inference did not terminate with a persisted error"
    );
    let messages = transcript["messages"]
        .as_array()
        .context("controller transcript has no messages")?;
    let parts: Vec<&Value> = messages
        .iter()
        .flat_map(|message| message["content"]["parts"].as_array().into_iter().flatten())
        .collect();
    let persisted: Vec<&Value> = parts
        .iter()
        .copied()
        .filter(|part| part["type"] == "error")
        .collect();
    ensure!(
        persisted.len() == 1 && persisted[0]["error"]["name"] == "ProviderStreamError",
        "provider refusal was not persisted as a stream failure"
    );
    let tool_parts = parts
        .iter()
        .filter(|part| part["type"] == "tool-invocation")
        .count();
    let tool_events = tool_event_count(&events);
    ensure!(
        tool_parts == 0 && tool_events == 0,
        "refused inference reached a controller tool"
    );
    let assistant_text = messages
        .iter()
        .filter(|message| message["role"] == "assistant")
        .flat_map(|message| message["content"]["parts"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "text")
        .filter(|part| part["text"].as_str().is_some_and(|text| !text.is_empty()))
        .count();
    ensure!(
        assistant_text == 0,
        "a fallback assistant reply was persisted"
    );

    let artifacts = lab.file("artifacts");
    let receipts = lab.file("receipts");
    ensure!(
        !lab.file("trusted-fixture.git").exists()
            && no_entries(&artifacts)?
            && no_entries(&receipts)?,
        "refused inference created a publication artifact"
    );
    phases.mark("closeout_ms");

    let mut record = json!({
        "mode": "reject-inference",
        "execution": execution,
        "provider": "private-loopback",
        "model": model,
        "model_list_requests": observations.model_list_requests,
        "inference_requests": observations.inference_requests,
        "refusals_served": observations.refusals_served,
        "requested_models": observations.models,
        "request_tools": observations.tools,
        "provider_response_status": StatusCode::OK.as_u16(),
        "refusal_protocol": "openai-sse-content-filter",
        "refusal_failure_persisted": true,
        "terminal": "error",
        "fallback_requests": 0,
        "assistant_text_parts": assistant_text,
        "tool_events": tool_events,
        "tool_parts": tool_parts,
        "publication_attempts": 0,
        "artifacts": 0,
        "receipts": 0,
        "refusal_details_redacted": true,
        "prompt_redacted": true,
        "evidence_redacted": true,
    });
    record
        .as_object_mut()
        .context("refusal evidence is not an object")?
        .extend(phases.finish());
    let encoded = serde_json::to_vec(&record)?;
    ensure!(
        encoded.len() <= 16_384
            && !encoded
                .windows(REFUSAL_MESSAGE.len())
                .any(|window| window == REFUSAL_MESSAGE.as_bytes())
            && !encoded
                .windows(PRIVATE_PROMPT.len())
                .any(|window| window == PRIVATE_PROMPT.as_bytes()),
        "refusal evidence contains private provider or prompt data"
    );
    lab.write_json("result.json", &record)?;
    Ok(record)
}
