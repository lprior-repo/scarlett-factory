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
const REQUEST_OTHER_TOOL: &str = "Emit the fixture's other tool call.";
const REQUEST_BATCH: &str = "Emit both fixture tool calls.";
const LIST_TOOL: &str = "list-available-agents";
const REQUEST_REUSE: &str = "Reuse the same provider call ID on the next round.";
const REQUEST_LATER: &str = "Ask for another tool in the next round.";

async fn fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'Fixture', now(), now())")
        .bind(crate::units::contract::agent_api::stored_scope::test_support::PROJECT)
        .execute(&pool).await?;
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
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", crate::units::contract::agent_api::stored_scope::test_support::PROJECT.to_string());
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

fn second_tool_round(body: &Value) -> Option<Response> {
    let input = body["input"].as_array()?;
    let mode = input.iter().filter_map(|item| item["content"].as_array())
        .flatten().find_map(|part| match part["text"].as_str()? {
            REQUEST_REUSE => Some(REQUEST_REUSE),
            REQUEST_LATER => Some(REQUEST_LATER),
            _ => None,
        })?;
    let calls = input.iter().filter(|item| item["type"] == "function_call_output").count();
    let (id, name) = match calls {
        0 => ("call_fixture", LIST_TOOL),
        1 if mode == REQUEST_REUSE => ("call_fixture", "list-available-tools"),
        1 => ("call_later", "list-available-tools"),
        _ => return None,
    };
    Some(Json(json!({"id":format!("resp-round-{calls}"),"status":"completed",
        "usage":{"input_tokens":11,"output_tokens":5,"total_tokens":16},
        "output":[{"type":"function_call","id":format!("fc-{calls}"),"call_id":id,"name":name,
            "arguments":if calls == 0 { "{}" } else { "{\"limit\":1}" }}]
    })).into_response())
}

async fn responses(
    State(captured): State<Arc<Mutex<Vec<Value>>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
    if let Some(response) = second_tool_round(&body) {
        captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(body);
        return response;
    }
    let batch = body["input"].as_array().is_some_and(|input| input.iter().any(|item|
        item["role"] == "user" && item["content"].as_array().is_some_and(|parts|
            parts.iter().any(|part| part["text"] == REQUEST_BATCH))));
    let other_tool = body["input"].as_array().is_some_and(|input| input.iter().any(|item|
        item["role"] == "user" && item["content"].as_array().is_some_and(|parts|
            parts.iter().any(|part| part["text"] == REQUEST_OTHER_TOOL))));
    let emit_call = body["input"].as_array().is_some_and(|input| {
        !input
            .iter()
            .any(|item| item["type"] == "function_call_output")
            && input.iter().any(|item| {
                item["role"] == "user"
                    && item["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["text"] == REQUEST_TOOL || part["text"] == REQUEST_OTHER_TOOL || part["text"] == REQUEST_BATCH))
            })
    });
    let stream = body["stream"] == true;
    let answer = match body.pointer("/text/format/schema/properties/ok/type").and_then(Value::as_str) {
        Some(_) => r#"{"ok":true}"#,
        None => ANSWER,
    };
    captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(body);
    let mut reply = json!({
        "id": "resp-stored-native",
        "output": [{"type":"message","id":"msg-stored-native","role":"assistant",
            "content":[{"type":"output_text","text":answer}]}],
        "status": "completed",
        "usage": {"input_tokens": 11, "output_tokens": 5, "total_tokens": 16,
            "output_tokens_details":{"reasoning_tokens":3}}
    });
    if !emit_call {
        if stream {
            let frames = [
                json!({"type":"response.output_text.delta","item_id":"msg-stored-native","output_index":0,"content_index":0,"delta":answer}),
                json!({"type":"response.completed","response":reply}),
            ];
            let sse = frames.iter().map(|frame| format!("data: {frame}\n\n")).collect::<String>();
            return ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response();
        }
        return ([("x-provider-request-id", "fixture-request")], Json(reply)).into_response();
    }
    let call = json!({"type":"function_call","id":"fc_fixture","call_id":"call_fixture",
        "name":if other_tool { "list-available-tools" } else { LIST_TOOL },"arguments":"{}"});
    if !stream {
        reply["output"] = if batch {
            json!([call, {"type":"function_call","id":"fc_later","call_id":"call_later",
                "name":"list-available-tools","arguments":"{}"}])
        } else {
            json!([call])
        };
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
    sqlx::query("UPDATE scarlett_agents SET org_id = 'local' WHERE id IN ('stored-native-agent', 'stored-draft-agent', 'stored-foreign-agent', 'stored-public-agent', 'stored-no-model-agent')")
        .execute(pool).await?;
    sqlx::query("UPDATE scarlett_agent_versions SET org_id = 'local' WHERE id IN ('ver-stored-native', 'ver-stored-draft', 'ver-stored-foreign', 'ver-stored-public', 'ver-stored-no-model')")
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
async fn response_cache_reuses_identical_turns_and_separates_prompts() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let model = Loopback::start().await?;
    let router = model.router(router);
    let option = json!({"responseCache":{"ttlSeconds":60}});
    let (status, first) = generate(&router, "stored-native-agent", option.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["text"], ANSWER);
    let (status, second) = generate(&router, "stored-native-agent", option).await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["text"], ANSWER);
    assert_eq!(first["response"]["headers"]["x-provider-request-id"], "fixture-request");
    assert_eq!(second["response"]["headers"]["x-provider-request-id"], "fixture-request");
    assert_ne!(first["runId"], second["runId"]);
    assert_eq!(model.requests().len(), 1);
    let (status, third) = generate(&router, "stored-native-agent", json!({"messages":"A different prompt", "responseCache":{"ttlSeconds":60}})).await?;
    assert_eq!(status, StatusCode::OK, "{third}");
    assert_eq!(model.requests().len(), 2);
    let (status, _) = generate(&router, "stored-native-agent", json!({"responseCache":{"ttlSeconds":0}})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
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
async fn stored_tool_definitions_reach_the_provider() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({"json":{"type":"object","properties":{}}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'")
        .bind(json!({
            "agents":{"id":LIST_TOOL,"description":"Find agents","inputSchema":schema.to_string()},
            "tools":{"id":"list-available-tools","description":"Find tools","inputSchema":schema.to_string()}
        }))
        .execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, response) = generate(&router, "stored-native-agent", json!({"activeTools":[LIST_TOOL]})).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let requests = provider.requests();
    let single = requests[0]["tools"].as_array().ok_or("missing single tool")?;
    assert_eq!(single.len(), 1);
    assert_eq!(single[0]["name"], LIST_TOOL);
    assert_eq!(single[0]["description"], "Find agents");
    let (status, response) = generate(&router, "stored-native-agent", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let requests = provider.requests();
    let tools = requests[1]["tools"].as_array().ok_or("missing tools")?;
    assert_eq!(tools.len(), 2);
    for (name, description) in [(LIST_TOOL, "Find agents"), ("list-available-tools", "Find tools")] {
        let tool = tools.iter().find(|tool| tool["name"] == name).ok_or("missing tool")?;
        assert_eq!(tool["description"], description);
        assert_eq!(tool["parameters"]["type"], "object");
        assert_eq!(tool["parameters"]["properties"], json!({}));
    }
    Ok(())
}

#[tokio::test]
async fn stored_approval_options_suspend_and_resume_tool_execution() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for (per_tool, approved) in [(true, true), (false, false)] {
        let tool = json!({"id":LIST_TOOL,"description":"List available agents.",
            "inputSchema":json!({"json":{"type":"object","properties":{}}}).to_string(),
            "requireApproval":per_tool});
        sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1, "defaultOptions"=$2 WHERE id='ver-stored-native'"#)
            .bind(json!({(LIST_TOOL):tool}))
            .bind(json!({"requireToolApproval":!per_tool}))
            .execute(&pool).await?;
        let (status, prepared) = send(&router, Method::POST,
            "/api/agents/stored-native-agent/prepare", Some(json!({"messages":PROMPT}))).await?;
        assert_eq!(status, StatusCode::OK, "{prepared}");
        assert_eq!(prepared["workflowInput"]["toolsMetadata"][0]["requireApproval"], true);
        if !per_tool {
            assert_eq!(prepared["workflowInput"]["options"]["requireToolApproval"], true);
        }
        let run_id = format!("approval-{}", uuid::Uuid::new_v4());
        let before = provider.requests().len();
        let (status, suspended) = generate(&router, "stored-native-agent", json!({
            "messages":REQUEST_TOOL,"runId":run_id
        })).await?;
        assert_eq!(status, StatusCode::OK, "{suspended}");
        assert_eq!(suspended["finishReason"], "suspended");
        assert_eq!(suspended["suspendPayload"]["requireToolApproval"]["toolName"], LIST_TOOL);
        assert_eq!(suspended["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_fixture");
        assert_eq!(provider.requests().len(), before + 1);
        let route = if approved { "approve-tool-call-generate" } else { "decline-tool-call-generate" };
        let (status, result) = send(&router, Method::POST,
            &format!("/api/agents/stored-native-agent/{route}"),
            Some(json!({"runId":run_id,"toolCallId":"call_fixture",
                "approvalBinding":suspended["suspendPayload"]["requireToolApproval"]["approvalBinding"]}))).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["text"], ANSWER);
        let requests = provider.requests();
        assert_eq!(requests.len(), before + 2);
        let charged: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT call_id) FROM factory_agent_calls WHERE run_id=$1 AND agent_id=$2",
        ).bind(&run_id).bind("stored-native-agent").fetch_one(&pool).await?;
        assert_eq!(charged, 2, "the initial and resumed sends each have a distinct charge");
        let initial_tool = &requests[before]["tools"][0];
        assert_eq!(initial_tool["name"], LIST_TOOL);
        assert_eq!(initial_tool["description"], "List available agents.");
        assert_eq!(initial_tool["parameters"]["type"], "object");
        assert_eq!(initial_tool["parameters"]["properties"], json!({}));
        assert_eq!(requests[before + 1]["tools"][0], *initial_tool);
        let output = requests[before + 1]["input"].as_array()
            .and_then(|items| items.iter().find(|item| item["type"] == "function_call_output"))
            .ok_or("missing continuation output")?;
        let output: Value = serde_json::from_str(output["output"].as_str().ok_or("missing output")?)?;
        if approved {
            assert!(output["agents"].as_array().is_some_and(|agents| !agents.is_empty()));
        } else {
            assert_eq!(output["error"], "Tool call was not approved by the user");
        }
    }
    Ok(())
}

#[tokio::test]
async fn mixed_tool_approval_only_suspends_the_protected_tool() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({"json":{"type":"object","properties":{}}}).to_string();
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'")
        .bind(json!({
            "agents":{"id":LIST_TOOL,"description":"Find agents","inputSchema":schema,"requireApproval":true},
            "tools":{"id":"list-available-tools","description":"Find tools","inputSchema":schema,"requireApproval":false}
        })).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, prepared) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/prepare", Some(json!({"messages":PROMPT}))).await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    let metadata = prepared["workflowInput"]["toolsMetadata"].as_array().ok_or("missing metadata")?;
    assert_eq!(metadata.iter().find(|tool| tool["name"] == LIST_TOOL).ok_or("missing protected tool")?["requireApproval"], true);
    assert!(metadata.iter().find(|tool| tool["name"] == "list-available-tools").ok_or("missing unprotected tool")?.get("requireApproval").is_none());
    let (status, result) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_OTHER_TOOL})).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let output = requests[1]["input"].as_array().and_then(|items|
        items.iter().find(|item| item["type"] == "function_call_output"))
        .ok_or("missing unprotected tool result")?;
    let result: Value = serde_json::from_str(output["output"].as_str().ok_or("missing output")?)?;
    assert!(result["tools"].is_array(), "{result}");
    let (status, result) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_TOOL})).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["finishReason"], "suspended");
    assert_eq!(result["suspendPayload"]["requireToolApproval"]["toolName"], LIST_TOOL);
    assert_eq!(provider.requests().len(), 3);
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
async fn reasoning_model_stream_without_memory_returns_text_and_distinct_agent_run_ids() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET model = $1 WHERE id IN ('ver-stored-native','ver-stored-public')"#)
        .bind(json!({"provider":"openai","name":"o4-mini"}))
        .execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let mut run_ids = Vec::new();
    for agent in ["stored-native-agent", "stored-public-agent"] {
        let response = send_raw(&router, Method::POST, &format!("/api/agents/{agent}/stream"),
            Some(json!({"messages":PROMPT}))).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = tokio::time::timeout(Duration::from_secs(5), axum::body::to_bytes(response.into_body(), 64 * 1024)).await??;
        let events = std::str::from_utf8(&bytes)?.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter(|line| *line != "[DONE]")
            .map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
        let run_id = events.first().and_then(|event| event["runId"].as_str()).ok_or("missing run ID")?;
        assert!(uuid::Uuid::parse_str(run_id).is_ok());
        assert!(events.iter().all(|event| event["runId"] == run_id));
        assert!(events.iter().any(|event| event["type"] == "text-delta" && event["payload"]["text"] == ANSWER), "{events:?}");
        assert!(events.iter().any(|event| event["type"] == "finish" &&
            event["payload"]["output"]["usage"]["reasoningTokens"] == 3), "{events:?}");
        assert!(!events.iter().any(|event| event["type"] == "error"), "{events:?}");
        run_ids.push(run_id.to_owned());
    }
    assert_ne!(run_ids[0], run_ids[1]);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request["model"] == "o4-mini" && request["stream"] == true));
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

#[path = "approval_batch_tests.rs"]
mod approval_batch_tests;

#[path = "file_agent_tests.rs"]
mod file_agent_tests;
#[path = "stored_browser_tests.rs"]
mod stored_browser_tests;
#[path = "stored_skill_tests.rs"]
mod stored_skill_tests;
#[path = "personal_data_tests.rs"]
mod personal_data_tests;
#[path = "stream_pacing_tests.rs"]
mod stream_pacing_tests;
#[path = "stored_input_tests.rs"]
mod stored_input_tests;

#[path = "stored_tool_selection_tests.rs"]
mod stored_tool_selection_tests;

#[path = "stored_context_tests.rs"]
mod stored_context_tests;

#[path = "optional_memory_tests.rs"]
mod optional_memory_tests;

#[path = "reasoning_memory_tests.rs"]
mod reasoning_memory_tests;

#[path = "preparation_corpus_tests.rs"]
mod preparation_corpus_tests;

#[path = "memory_options_tests.rs"]
mod memory_options_tests;

#[path = "model_options_tests.rs"]
mod model_options_tests;

#[path = "stream_admission_tests.rs"]
mod stream_admission_tests;

#[path = "stream_abort_tests.rs"]
mod stream_abort_tests;

#[path = "prepared_conversation_tests.rs"]
mod prepared_conversation_tests;
