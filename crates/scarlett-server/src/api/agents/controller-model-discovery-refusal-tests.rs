use std::{
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    routing::{get, post},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};
use tower::ServiceExt;

use crate::units::agent_controller::{TurnRuntime, ensure_thread, test_support::storage_at};
use crate::units::{CustomProviders, DispatchRuntime, Original, ProjectReads};

const PROVIDER_ID: &str = "discovery-refusal-provider";
const MODEL_ID: &str = "alpha";
const API_KEY: &str = "discovery-refusal-private-key";
const PROMPT: &str = "discovery-refusal-private-prompt";
const REFUSAL: &str = "discovery-refusal-private-detail";

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Default)]
struct Observations {
    model_lists: AtomicUsize,
    inference: Mutex<Vec<Value>>,
}

async fn list_models(state: axum::extract::State<Arc<Observations>>) -> Json<Value> {
    state.model_lists.fetch_add(1, Ordering::SeqCst);
    Json(json!({"object":"list","data":[{"id":MODEL_ID,"object":"model"}]}))
}

async fn refuse_inference(
    state: axum::extract::State<Arc<Observations>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> ([(header::HeaderName, &'static str); 1], String) {
    state
        .inference
        .lock()
        .expect("inference observations")
        .push(json!({
            "model": request["model"],
            "authorization": headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
        }));
    let chunk = json!({
        "id":"chatcmpl-discovery-refusal",
        "object":"chat.completion.chunk",
        "created":0,
        "model":MODEL_ID,
        "choices":[{"index":0,"delta":{"refusal":REFUSAL},"finish_reason":"content_filter"}]
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
    )
}

async fn json_request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn provider_server()
-> TestResult<(String, Arc<Observations>, JoinHandle<std::io::Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let observations = Arc::new(Observations::default());
    let app = Router::new()
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(refuse_inference))
        .with_state(Arc::clone(&observations));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((format!("http://{address}/v1"), observations, server))
}

#[tokio::test]
async fn discovered_custom_model_passes_controller_readiness_then_persists_inference_refusal()
-> TestResult {
    let (provider_url, observations, server) = provider_server().await?;
    let _server_guard = ServerGuard(server);
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    crate::units::custom_provider_readiness::ensure_schema(&storage.pool).await?;
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000001','local','local','Fixture',now(),now())").execute(&storage.pool).await?;
    ensure_thread(&storage.pool, "discovery-refusal-session", "local", "").await?;
    sqlx::query("UPDATE scarlett_threads SET org_id='local', project_id='00000000-0000-4000-8000-000000000001' WHERE id='discovery-refusal-session'").execute(&storage.pool).await?;
    let (router, _runtime, _shutdown) = app_router(storage.clone(), provider_url.clone());
    let (status, check) = json_request(
        &router,
        Method::POST,
        "/web/config/custom-providers/check",
        Some(json!({"url": provider_url, "apiKey": API_KEY})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{check}");
    let discovered_models = check["check"]["models"]["models"]
        .as_array()
        .ok_or("provider model discovery omitted models")?;
    assert_eq!(discovered_models.len(), 1);
    assert_eq!(discovered_models[0], MODEL_ID);
    let discovered_model = discovered_models[0]
        .as_str()
        .ok_or("discovered model ID is not a string")?;
    let selected_model = format!("{PROVIDER_ID}/{discovered_model}");
    let (status, saved) = json_request(
        &router,
        Method::POST,
        "/web/config/custom-providers",
        Some(json!({
            "name": PROVIDER_ID,
            "url": provider_url,
            "apiKey": API_KEY,
            "check": false,
            "models": [discovered_model],
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["provider"]["id"], PROVIDER_ID);
    sqlx::query(r#"UPDATE scarlett_threads SET metadata=metadata || $2::jsonb WHERE id=$1"#)
        .bind("discovery-refusal-session")
        .bind(json!({"currentModelId":selected_model,"factoryModelSelection":{"kind":"model"}}))
        .execute(&storage.pool)
        .await?;

    let (status, created) = json_request(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({
            "sessionId": "discovery-refusal-session",
            "resourceId": "local",
            "threadId": "discovery-refusal-session",
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, submitted) = json_request(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions/discovery-refusal-session/messages",
        Some(json!({"message":PROMPT})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{submitted}");

    let transcript = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (status, body) = json_request(
                &router,
                Method::GET,
                "/api/agent-controller/code/sessions/discovery-refusal-session/threads/discovery-refusal-session/messages",
                None,
            )
            .await?;
            if status == StatusCode::OK
                && body["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|message| {
                        message["content"]["parts"].as_array().is_some_and(|parts| {
                            parts.iter().any(|part| part["type"] == "error")
                        })
                    })
                })
            {
                return Ok::<_, Box<dyn Error + Send + Sync>>(body);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await??;
    let messages = transcript["messages"]
        .as_array()
        .ok_or("controller transcript omitted messages")?;
    let error_parts: Vec<_> = messages
        .iter()
        .flat_map(|message| message["content"]["parts"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "error")
        .collect();
    assert_eq!(error_parts.len(), 1);
    assert_eq!(
        error_parts[0]["error"],
        json!({"name": "ProviderStreamError"})
    );
    let user_signals: Vec<_> = messages
        .iter()
        .filter(|message| message["role"] == "signal")
        .collect();
    assert_eq!(user_signals.len(), 1);
    assert!(
        user_signals[0]["content"]["parts"]
            .as_array()
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["type"] == "text" && part["text"] == PROMPT)
            })
    );
    assert!(!messages.iter().any(|message| {
        message["role"] == "assistant"
            && message["content"]["parts"].as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["type"] == "text" || part["type"] == "tool-invocation")
            })
    }));

    let inference = observations
        .inference
        .lock()
        .map_err(|_| "inference observations poisoned")?;
    assert_eq!(observations.model_lists.load(Ordering::SeqCst), 1);
    assert_eq!(inference.len(), 1);
    assert_eq!(inference[0]["model"], MODEL_ID);
    assert_eq!(inference[0]["authorization"], format!("Bearer {API_KEY}"));
    assert!(!transcript.to_string().contains(API_KEY));
    assert!(!transcript.to_string().contains(REFUSAL));
    Ok(())
}

struct ServerGuard(JoinHandle<std::io::Result<()>>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn app_router(
    storage: ProjectReads,
    provider_url: String,
) -> (Router, DispatchRuntime, tokio::sync::watch::Sender<bool>) {
    let (shutdown, stopped) = tokio::sync::watch::channel(false);
    let mut runtime = DispatchRuntime::new(storage.pool.clone(), stopped);
    runtime.turns = Arc::new(TurnRuntime::for_test_provider(
        storage.pool.clone(),
        Arc::clone(&runtime.live_runs),
        provider_url,
    ));
    let router = crate::units::router(
        storage.clone(),
        Arc::default(),
        Arc::default(),
        Original::Disabled,
        runtime.clone(),
    )
    .layer(axum::Extension(Arc::new(CustomProviders::new(
        storage.pool.clone(),
        storage.sandbox_env_key.clone(),
        false,
    ))));
    (router, runtime, shutdown)
}
