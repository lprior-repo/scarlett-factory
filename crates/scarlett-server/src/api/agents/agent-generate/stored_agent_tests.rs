use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use super::ProviderEndpointOverride;

const PROMPT: &str = "Summarize the persisted stored-agent configuration.";
const ANSWER: &str = "The persisted stored agent answered from the fixture provider.";
const INSTRUCTIONS: &str = "You are the persisted stored native agent.";
const MODEL: &str = "gpt-4o-mini";
const OVERRIDE_MODEL: &str = "gpt-4o-mini-long";
const PUBLIC_MODEL: &str = "gpt-4o";
const KEY: &str = "stored-agent-fixture-key";
const GENERATE: &str = "/api/agents/{id}/generate";
const REQUEST_TOOL: &str = "Emit the fixture's unsolicited tool call.";
const LIST_TOOL: &str = "list-available-agents";

async fn fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    Ok((router, pool))
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let response = send_raw(router, method, uri, body).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4_194_304).await?;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

async fn send_raw(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<Response, Box<dyn Error>> {
    let builder = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost");
    let request = if let Some(body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body.to_string()))?
    } else {
        builder.body(axum::body::Body::empty())?
    };
    Ok(router.clone().oneshot(request).await?)
}

struct Loopback {
    base: String,
    captured: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Loopback {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let app = Router::new()
            .route("/v1/responses", post(responses))
            .with_state(captured.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            base,
            captured,
            server,
        })
    }

    fn requests(&self) -> Vec<Value> {
        self.captured.lock().unwrap().clone()
    }

    fn router(&self, router: Router) -> Router {
        router.layer(Extension(ProviderEndpointOverride {
            base: self.base.clone(),
            key: KEY.to_owned(),
        }))
    }
}

async fn responses(
    State(captured): State<Arc<Mutex<Vec<Value>>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
    let emit_call = body["input"].as_array().is_some_and(|input| {
        !input
            .iter()
            .any(|item| item["type"] == "function_call_output")
            && input.iter().any(|item| {
                item["role"] == "user"
                    && item["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["text"] == REQUEST_TOOL))
            })
    });
    let stream = body["stream"] == true;
    captured.lock().unwrap().push(body);
    let mut reply = json!({
        "id": "resp-stored-native",
        "output": [{"type":"message","id":"msg-stored-native","role":"assistant",
            "content":[{"type":"output_text","text":ANSWER}]}],
        "status": "completed",
        "usage": {"input_tokens": 11, "output_tokens": 5, "total_tokens": 16}
    });
    if !emit_call {
        return Json(reply).into_response();
    }
    let call = json!({"type":"function_call","id":"fc_fixture","call_id":"call_fixture",
        "name":LIST_TOOL,"arguments":"{}"});
    if !stream {
        reply["output"] = json!([call]);
        return Json(reply).into_response();
    }
    reply["output"].as_array_mut().unwrap().push(call.clone());
    let frames = [
        json!({"type":"response.output_item.added","item":call}),
        json!({"type":"response.function_call_arguments.done","item_id":"fc_fixture"}),
        json!({"type":"response.output_item.done","item":call}),
        json!({"type":"response.completed","response":reply}),
    ];
    let sse = frames
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect::<String>();
    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
}

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agents (id, status, "activeVersionId", "authorId", visibility, "createdAt", "updatedAt") VALUES
        ('stored-native-agent', 'published', 'ver-stored-native', 'local', NULL, now(), now()),
        ('stored-draft-agent', 'draft', 'ver-stored-draft', 'local', NULL, now(), now()),
        ('stored-foreign-agent', 'published', 'ver-stored-foreign', 'other-org', NULL, now(), now()),
        ('stored-public-agent', 'published', 'ver-stored-public', 'other-org', 'public', now(), now()),
        ('stored-no-model-agent', 'published', 'ver-stored-no-model', 'local', NULL, now(), now())"#)
        .execute(pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id, "agentId", "versionNumber", name, instructions, model, "createdAt") VALUES
        ('ver-stored-native', 'stored-native-agent', 1, 'Stored Native Agent', $1, $2::jsonb, now()),
        ('ver-stored-draft', 'stored-draft-agent', 1, 'Stored Draft Agent', $1, $2::jsonb, now()),
        ('ver-stored-foreign', 'stored-foreign-agent', 1, 'Stored Foreign Agent', $1, $2::jsonb, now()),
        ('ver-stored-public', 'stored-public-agent', 1, 'Stored Public Agent', $1, $3::jsonb, now()),
        ('ver-stored-no-model', 'stored-no-model-agent', 1, 'Stored No Model Agent', $1, '{}'::jsonb, now())"#)
        .bind(INSTRUCTIONS)
        .bind(json!({"provider": "openai", "name": MODEL}))
        .bind(json!({"provider": "openai", "name": PUBLIC_MODEL}))
        .execute(pool).await?;
    Ok(())
}

async fn generate(
    router: &Router,
    agent_id: &str,
    extra: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut body = json!({"messages": PROMPT, "runId": format!("stored-run-{agent_id}-{}", uuid::Uuid::new_v4())});
    if let Some(object) = extra.as_object() {
        for (key, value) in object {
            body[key.clone()] = value.clone();
        }
    }
    send(
        router,
        Method::POST,
        &GENERATE.replace("{id}", agent_id),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn published_local_stored_agent_config_reaches_the_generation_adapter()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);

    let (status, response) = generate(&router, "stored-native-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], MODEL);
    let wire = requests[0].to_string();
    assert!(wire.contains(INSTRUCTIONS), "{wire}");
    assert!(
        requests[0]["input"]
            .as_array()
            .is_some_and(|input| !input.is_empty()),
        "{wire}"
    );

    let (status, response) = generate(&router, "stored-native-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0], requests[1],
        "the persisted config is deterministic across runs"
    );
    Ok(())
}

#[tokio::test]
async fn stored_tool_choice_none_omits_tools_and_prevents_invocation() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1, "defaultOptions"=$2 WHERE id='ver-stored-native'"#)
        .bind(json!({(LIST_TOOL):{
            "id":LIST_TOOL,
            "description":"List available agents.",
            "inputSchema":json!({"json":{"type":"object","properties":{}}}).to_string()
        }}))
        .bind(json!({"toolChoice":"none"}))
        .execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let agent = "stored-native-agent";

    let (status, response) = generate(&router, agent, json!({"activeTools":[LIST_TOOL]})).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);

    let (status, response) = generate(
        &router,
        agent,
        json!({"messages":REQUEST_TOOL,"activeTools":[LIST_TOOL],"toolChoice":"auto"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{response}");
    assert_eq!(response["error"], "Invalid response from model provider");

    let (status, response) = generate(
        &router,
        agent,
        json!({"messages":[{"role":"assistant","content":[{"type":"function_call","name":LIST_TOOL}]}]}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{response}");

    check_disabled_stream(&router).await?;
    sqlx::query(
        r#"UPDATE scarlett_agent_versions SET "defaultOptions"=$1 WHERE id='ver-stored-native'"#,
    )
    .bind(json!({"toolChoice":"none","maxSteps":1}))
    .execute(&pool)
    .await?;
    let (status, response) = generate(&router, agent, Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{response}");
    assert_eq!(
        response["error"],
        "Unsupported native generation option: defaultOptions"
    );

    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        3,
        "no tool continuations or injected calls: {requests:?}"
    );
    for request in requests {
        assert_eq!(request["tool_choice"], "none", "{request}");
        assert!(request.get("tools").is_none(), "{request}");
    }
    check_enabled_tool(&router, &provider).await
}

#[tokio::test]
async fn stored_agent_tools_run_through_the_native_pipeline() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    const UPDATE_TOOLS: &str =
        "UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'";
    let config_for = |id: &str| {
        json!({(id):{
            "id":id,
            "description":"List available agents.",
            "inputSchema":json!({"json":{"type":"object","properties":{}}}).to_string()
        }})
    };
    sqlx::query(UPDATE_TOOLS)
        .bind(config_for("unregistered-stored-tool"))
        .execute(&pool)
        .await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, response) = generate(&router, "stored-native-agent", json!({})).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{response}");
    assert!(provider.requests().is_empty());

    sqlx::query(UPDATE_TOOLS)
        .bind(config_for(LIST_TOOL))
        .execute(&pool)
        .await?;
    let (status, response) = generate(
        &router,
        "stored-native-agent",
        json!({"messages":REQUEST_TOOL}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);

    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        2,
        "the stored tool continuation reached the provider: {requests:?}"
    );
    let initial = &requests[0];
    let continuation = &requests[1];
    assert_eq!(initial["tools"][0]["name"], LIST_TOOL);
    assert_eq!(initial["tool_choice"], json!("auto"));
    let output = continuation["input"]
        .as_array()
        .and_then(|items| items.last())
        .ok_or("missing continuation output")?;
    assert_eq!(output["type"], "function_call_output");
    assert_eq!(output["call_id"], "call_fixture");
    let result: Value =
        serde_json::from_str(output["output"].as_str().ok_or("missing tool result")?)?;
    assert!(
        result["agents"]
            .as_array()
            .is_some_and(|agents| !agents.is_empty())
    );
    Ok(())
}

async fn check_enabled_tool(router: &Router, provider: &Loopback) -> Result<(), Box<dyn Error>> {
    let (status, response) = generate(
        router,
        "workflow-builder",
        json!({"messages":REQUEST_TOOL,"model":format!("openai/{MODEL}"),"activeTools":[LIST_TOOL]}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);
    let requests = provider.requests();
    let [.., initial, continuation] = requests.as_slice() else {
        return Err("expected an enabled tool continuation".into());
    };
    assert_eq!(requests.len(), 5);
    assert_eq!(initial["tools"][0]["name"], LIST_TOOL);
    let output = continuation["input"]
        .as_array()
        .and_then(|items| items.last())
        .ok_or("missing continuation output")?;
    assert_eq!(output["type"], "function_call_output");
    assert_eq!(output["call_id"], "call_fixture");
    let result: Value =
        serde_json::from_str(output["output"].as_str().ok_or("missing tool result")?)?;
    assert!(
        result["agents"]
            .as_array()
            .is_some_and(|agents| !agents.is_empty())
    );
    Ok(())
}

async fn check_disabled_stream(router: &Router) -> Result<(), Box<dyn Error>> {
    let response = send_raw(
        router,
        Method::POST,
        "/api/agents/stored-native-agent/stream",
        Some(json!({"messages":REQUEST_TOOL,"activeTools":[LIST_TOOL]})),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = tokio::time::timeout(
        Duration::from_secs(5),
        axum::body::to_bytes(response.into_body(), 64 * 1024),
    )
    .await??;
    let events = std::str::from_utf8(&body)?
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(
        events.iter().all(|event| event["type"]
            .as_str()
            .is_some_and(|kind| !kind.starts_with("tool-"))),
        "{events:?}"
    );
    assert_eq!(
        events
            .last()
            .and_then(|event| event.pointer("/payload/output/text")),
        Some(&json!(ANSWER))
    );
    Ok(())
}

#[tokio::test]
async fn draft_stored_agent_is_not_widened_to_generation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);

    let (status, response) = generate(&router, "stored-draft-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    assert_eq!(
        response["error"],
        json!("Agent with id stored-draft-agent not found")
    );
    assert!(model.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn foreign_private_stored_agent_is_not_visible_to_the_local_caller()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);

    let (status, response) = generate(&router, "stored-foreign-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    assert_eq!(
        response["error"],
        json!("Agent with id stored-foreign-agent not found")
    );
    assert!(model.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn public_stored_agent_generates_with_its_own_persisted_model() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);

    let (status, response) = generate(&router, "stored-public-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], PUBLIC_MODEL);
    assert!(requests[0].to_string().contains(INSTRUCTIONS));
    Ok(())
}

#[tokio::test]
async fn model_override_must_stay_on_the_persisted_provider() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);

    let (status, response) = generate(
        &router,
        "stored-native-agent",
        json!({"model": "anthropic/claude-3-5-sonnet"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{response}");
    assert_eq!(
        response["error"],
        json!("Unsupported native generation option: model override")
    );
    assert!(model.requests().is_empty());

    let (status, response) = generate(
        &router,
        "stored-native-agent",
        json!({"model": format!("openai/{OVERRIDE_MODEL}")}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], OVERRIDE_MODEL);
    Ok(())
}

#[tokio::test]
async fn generation_rejects_an_unowned_private_agent_and_an_unresolved_active_version()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agents SET "authorId" = NULL WHERE id = 'stored-public-agent'"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE scarlett_agents SET visibility = 'private' WHERE id = 'stored-public-agent'"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE scarlett_agents SET "activeVersionId" = 'ver-stored-draft' WHERE id = 'stored-native-agent'"#)
        .execute(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);
    let (status, body) = generate(&router, "stored-public-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = generate(&router, "stored-native-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert_eq!(
        body["error"],
        "Unsupported native generation option: published agent version"
    );
    assert!(model.requests().is_empty());
    Ok(())
}
#[tokio::test]
async fn published_agent_without_explicit_model_config_is_rejected() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);

    let (status, response) = generate(&router, "stored-no-model-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{response}");
    assert_eq!(
        response["error"],
        json!("Unsupported native generation option: configured model")
    );
    assert!(model.requests().is_empty());
    Ok(())
}
