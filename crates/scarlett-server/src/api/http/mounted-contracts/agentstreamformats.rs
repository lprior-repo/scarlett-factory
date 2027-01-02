use super::*;
use axum::{
    Json,
    body::Body,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};

#[path = "agentstreamformats_memory_images.rs"]
mod memory_images;

const MODEL: &str = "openai/gpt-4o-mini";
const ANSWER: &str = "legacy stream answer";
const FAILED: &str = concat!(
    "data: {\"type\":\"response.failed\",\"response\":{\"id\":\"response-1\",\"status\":\"failed\",\"error\":{\"message\":\"provider secret must not escape\"}}}\n\n"
);
const OUTPUT_ONLY: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"legacy stream answer\"}\n\n";
const COMPLETE: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"legacy \"}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"stream answer\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"response-1\",\"status\":\"completed\",\"output\":[{\"id\":\"message-1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"legacy stream answer\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":4,\"total_tokens\":6}}}\n\n"
);
const CRLF: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"legacy \"}\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"stream answer\"}\r\n\r\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"response-1\",\"status\":\"completed\",\"output\":[{\"id\":\"message-1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"legacy stream answer\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":4,\"total_tokens\":6}}}\r\n\r\n";

#[derive(Clone)]
struct ProviderState {
    requests: Arc<Mutex<Vec<Value>>>,
    stream_body: &'static str,
}

async fn provider_response(
    State(state): State<ProviderState>,
    Json(request): Json<Value>,
) -> Response {
    state
        .requests
        .lock()
        .expect("request capture lock")
        .push(request.clone());
    if request["stream"] == true {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(state.stream_body))
            .expect("stream provider response");
    }
    Json(json!({
        "id":"response-1",
        "status":"completed",
        "output":[{"id":"message-1","type":"message","role":"assistant",
            "content":[{"type":"output_text","text":ANSWER}]}],
        "usage":{"input_tokens":2,"output_tokens":4,"total_tokens":6}
    }))
    .into_response()
}

async fn provider_with_stream(
    stream_body: &'static str,
) -> TestResult<(String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>)> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/responses", post(provider_response))
        .with_state(ProviderState {
            requests: Arc::clone(&requests),
            stream_body,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, requests, server))
}

/// Servers such as vLLM and LiteLLM send an empty tool list with plain text.
const CUSTOM_STREAM: &str = concat!(
    r#"data: {"id":"c1","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":"custom ","tool_calls":[]},"finish_reason":null}]}"#,
    "\n\n",
    r#"data: {"id":"c1","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"stream"},"finish_reason":"stop"}]}"#,
    "\n\n",
    r#"data: {"id":"c1","object":"chat.completion.chunk","choices":[],"usage":{"prompt_tokens":2,"completion_tokens":2,"total_tokens":4}}"#,
    "\n\ndata: [DONE]\n\n",
);

#[derive(Clone)]
struct CustomProviderState {
    requests: Arc<Mutex<Vec<Value>>>,
    auth: Arc<Mutex<Vec<Option<String>>>>,
    trace: Arc<Mutex<Vec<Option<String>>>>,
}

async fn custom_provider_response(
    State(state): State<CustomProviderState>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    let streaming = request["stream"] == true;
    state
        .requests
        .lock()
        .expect("request capture lock")
        .push(request);
    state.auth.lock().expect("auth capture lock").push(
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
    );
    state.trace.lock().expect("trace capture lock").push(
        headers
            .get("x-fixture")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
    );
    if streaming {
        return ([(header::CONTENT_TYPE, "text/event-stream")], CUSTOM_STREAM).into_response();
    }
    axum::Json(json!({
        "id":"custom-provider-response",
        "object":"chat.completion",
        "choices":[{"index":0,"message":{"role":"assistant","content":"custom provider answer","tool_calls":[]},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":2,"completion_tokens":4,"total_tokens":6}
    })).into_response()
}

async fn custom_provider_server()
-> TestResult<(String, CustomProviderState, tokio::task::JoinHandle<()>)> {
    let state = CustomProviderState {
        requests: Arc::new(Mutex::new(Vec::new())),
        auth: Arc::new(Mutex::new(Vec::new())),
        trace: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(custom_provider_response))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, state, server))
}

async fn save_custom_provider(fx: &Fixture, base: &str) -> TestResult {
    crate::units::custom_provider_readiness::ensure_schema(&fx.pool).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    let key = storage
        .sandbox_env_key
        .encrypt(&"fixture custom provider key")?;
    let headers = storage.sandbox_env_key.encrypt(&json!([
        {"name":"X-Fixture","value":"fixture-secret-header","secret":true}
    ]))?;
    sqlx::query(
        "INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'local', 'fixture-router', 'Fixture Router', $2, $3, 'bearer', $4, $5::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-0000000000c1")
    .bind(base)
    .bind(&key)
    .bind(&headers)
    .bind(json!(["fixture-model"]))
    .execute(&fx.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn generate_dispatches_to_saved_owner_scoped_custom_provider() -> TestResult {
    let fx = fixture().await?;
    let (base, captured, server) = custom_provider_server().await?;
    save_custom_provider(&fx, &base).await?;

    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/generate",
        Some(json!({
            "messages":[{"role":"user","content":"verify custom provider dispatch"}],
            "model":"fixture-router/fixture-model",
            "activeTools":[],
            "runId":"custom-provider-generate"
        })),
    )
    .await?;
    server.abort();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], "custom provider answer", "{body}");
    let requests = captured.requests.lock().expect("request capture lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], "fixture-model");
    assert_eq!(
        captured.auth.lock().expect("auth capture lock").as_slice(),
        &[Some("Bearer fixture custom provider key".to_owned())]
    );
    assert_eq!(
        captured
            .trace
            .lock()
            .expect("trace capture lock")
            .as_slice(),
        &[Some("fixture-secret-header".to_owned())]
    );
    drop(requests);
    Ok(())
}

async fn send_text(
    router: &Router,
    path: &str,
    body: Value,
) -> TestResult<(StatusCode, axum::http::HeaderMap, String)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", super::V1_PROJECT)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let reply = router.clone().oneshot(request).await?;
    let (status, headers) = (reply.status(), reply.headers().clone());
    let bytes = to_bytes(reply.into_body(), 1024 * 1024).await?;
    Ok((status, headers, String::from_utf8(bytes.to_vec())?))
}

#[tokio::test]
async fn stream_and_empty_messages_work_with_a_custom_provider() -> TestResult {
    let fx = fixture().await?;
    let (base, captured, server) = custom_provider_server().await?;
    save_custom_provider(&fx, &base).await?;
    let router = router_for(&fx).await?;
    let request = |messages: Value| {
        json!({
            "messages":messages,"model":"fixture-router/fixture-model","activeTools":[]
        })
    };
    let (status, headers, body) = send_text(
        &router,
        "/api/agents/workflow-builder/stream",
        request(json!([{"role":"user","content":"stream please"}])),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(headers[header::CONTENT_TYPE].to_str()?.starts_with("text/event-stream"));
    assert!(
        body.contains("custom ") && body.contains("stream"),
        "{body}"
    );
    assert!(!body.contains(r#""type":"error""#), "{body}");

    let (status, _, body) = send_text(
        &router,
        "/api/agents/workflow-builder/generate",
        request(json!([])),
    )
    .await?;
    server.abort();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let requests = captured.requests.lock().expect("request capture lock");
    assert_eq!(requests.len(), 1, "empty messages must not reach the model");
    assert_eq!(requests[0]["stream"], true);
    Ok(())
}

#[tokio::test]
async fn responses_api_runs_the_code_agent_on_a_custom_provider() -> TestResult {
    let fx = fixture().await?;
    let (base, captured, server) = custom_provider_server().await?;
    save_custom_provider(&fx, &base).await?;
    let router = router_for(&fx).await?;
    let model = "fixture-router/fixture-model";
    let (status, _, body) = send_text(
        &router,
        "/api/v1/responses",
        json!({"agent_id":"code-agent","model":model,"input":"first question","store":true}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first: Value = serde_json::from_str(&body)?;
    assert_eq!(first["status"], "completed", "{body}");
    assert_eq!(first["model"], model, "{body}");
    assert_eq!(
        first["output"][0]["content"][0]["text"],
        "custom provider answer"
    );
    assert_eq!(first["usage"]["total_tokens"], 6, "{body}");
    assert!(first.get("providerOptions").is_none(), "{body}");

    let (status, headers, body) = send_text(
        &router,
        "/api/v1/responses",
        json!({
            "previous_response_id":first["id"],"model":model,"input":"second question",
            "store":true,"stream":true
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers[header::CONTENT_TYPE],
        "text/event-stream; charset=utf-8"
    );
    let events: Vec<Value> = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(events[0]["type"], "response.created", "{body}");
    assert_eq!(events[0]["sequence_number"], 1, "{body}");
    let last = events.last().ok_or("no events")?;
    assert_eq!(last["type"], "response.completed", "{body}");
    assert_eq!(last["response"]["previous_response_id"], first["id"]);
    let id = last["response"]["id"].as_str().ok_or("no response id")?;
    let (status, stored) = send(
        &router,
        Method::GET,
        &format!("/api/v1/responses/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored, last["response"]);

    let (status, _, body) = send_text(
        &router,
        "/api/v1/responses",
        json!({"agent_id":"code-agent","input":"no model chosen"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _, body) = send_text(
        &router,
        "/api/v1/responses",
        json!({"agent_id":"code-agent","model":"no-such-provider/x","input":"hi"}),
    )
    .await?;
    server.abort();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    let requests = captured.requests.lock().expect("request capture lock");
    assert_eq!(requests.len(), 2);
    let texts: Vec<_> = requests[1]["messages"]
        .as_array()
        .ok_or("no messages")?
        .iter()
        .filter(|message| message["role"] != "system")
        .map(|message| message["role"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(texts, ["user", "assistant", "user"]);
    Ok(())
}

async fn provider() -> TestResult<(String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>)> {
    provider_with_stream(COMPLETE).await
}

fn routed(router: Router, base: String) -> Router {
    router.layer(axum::Extension(
        crate::units::agent_generate::ProviderEndpointOverride {
            base,
            key: "mounted-format-test-key".to_owned(),
        },
    ))
}

fn execution_body() -> Value {
    json!({
        "messages":[{"role":"user","content":"legacy request"}],
        "model":MODEL,
        "activeTools":[]
    })
}

#[tokio::test]
async fn incomplete_memory_scope_is_rejected_before_provider_dispatch() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    for (route, key) in [
        ("generate", "resourceId"),
        ("stream", "threadId"),
        ("generate", "resourceid"),
    ] {
        let mut body = execution_body();
        body[key] = json!("orphan");
        let (status, value) = send(
            &router,
            Method::POST,
            &format!("/api/agents/workflow-builder/{route}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        assert_eq!(
            value["error"],
            "Both threadId or resourceId must be provided"
        );
    }
    server.abort();
    assert!(requests.lock().expect("request capture lock").is_empty());
    Ok(())
}

#[tokio::test]
async fn native_code_agent_preserves_observational_memory_processor_error_and_status() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut body = execution_body();
    body["memory"] = json!({"resource":"local"});
    let (status, value) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(body),
    )
    .await?;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{value}");
    assert_eq!(
        value["error"],
        concat!(
            "Processor workflow code-agent-output-processor failed with status: failed — ",
            "ObservationalMemory (scope: 'thread') requires a threadId, but native generation ",
            "received no memory.thread value. Provide a valid memory.thread and memory.resource ",
            "in the request.; step processor:observational-memory: ",
            "ObservationalMemory (scope: 'thread') requires a threadId, but native generation ",
            "received no memory.thread value. Provide a valid memory.thread and memory.resource ",
            "in the request."
        ),
        "{value}"
    );
    Ok(())
}

#[tokio::test]
async fn instructions_enhance_validates_required_strings_before_no_model_response() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/agents/workflow-builder/instructions/enhance";

    let (status, invalid) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"instructions":"Be precise.","comment":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid["error"], "Invalid request body");
    assert_eq!(invalid["issues"][0]["field"], "comment");
    assert_eq!(
        invalid["issues"][0]["message"],
        "Invalid input: expected string, received null"
    );

    let (status, valid) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"instructions":"Be precise.","comment":"Make it clearer."})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        valid["error"],
        "No model with a configured API key found. Please set the required environment variable for your model provider."
    );
    Ok(())
}

#[tokio::test]
async fn direct_generation_creates_a_new_memory_thread() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = execution_body();
    body["runId"] = json!("direct-new-memory-thread");
    body["memory"] = json!({"thread":"brand-new-thread","resource":"local"});
    let (status, reply) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(requests.lock().expect("request capture lock").len(), 1);
    assert!(
        scarlett_runtime::pg::scarlett_memory::thread_exists(
            &fx.pool,
            "brand-new-thread",
            "local",
        )
        .await?
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn direct_generation_accepts_an_object_memory_thread_and_string_messages() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = execution_body();
    body["memory"] = json!({"thread":{"id":"object-memory-thread"},"resource":"local"});
    body["messages"] = json!(["first incoming turn", "second incoming turn"]);
    let (status, reply) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(body),
    )
    .await?;
    server.abort();
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(scarlett_runtime::pg::scarlett_memory::thread_exists(
        &fx.pool, "object-memory-thread", "local",
    ).await?);
    let captured = requests.lock().expect("request capture lock");
    let encoded = serde_json::to_string(captured.first().ok_or("no provider request")?)?;
    let first = encoded.find("first incoming turn").ok_or("first turn lost")?;
    let second = encoded.find("second incoming turn").ok_or("second turn lost")?;
    assert!(first < second);
    Ok(())
}

#[tokio::test]
async fn concurrent_direct_generation_admits_one_run_per_thread() -> TestResult {
    let fx = fixture().await?;
    let mut provider = crate::units::FleetLoopback::start(true)
        .await.map_err(std::io::Error::other)?;
    let router = provider.router(router_for(&fx).await?);
    let request = |run_id: &'static str| {
        let router = router.clone();
        async move {
            let mut body = execution_body();
            body["runId"] = json!(run_id);
            body["memory"] = json!({"thread":"concurrent-new-thread","resource":"local"});
            send(
                &router,
                Method::POST,
                "/api/agents/code-agent/generate",
                Some(body),
            )
            .await
        }
    };
    let first = request("concurrent-new-thread-a");
    tokio::pin!(first);
    tokio::select! {
        reply = &mut first => return Err(format!("first run ended before provider admission: {reply:?}").into()),
        request = provider.next_request() => { request.map_err(std::io::Error::other)?; }
    }
    let (second_status, second_reply) = request("concurrent-new-thread-b").await?;
    assert_eq!(second_status, StatusCode::CONFLICT, "{second_reply}");
    assert_eq!(second_reply["error"], "Thread already has an active run");
    assert_eq!(provider.requests().len(), 1);
    provider.release_first().map_err(std::io::Error::other)?;
    let (first_status, first_reply) = first.await?;
    assert_eq!(first_status, StatusCode::OK, "{first_reply}");
    let threads = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM scarlett_threads WHERE id='concurrent-new-thread'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(threads, 1);
    Ok(())
}

async fn journal_status(pool: &sqlx::PgPool, run_id: &str) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot
         WHERE workflow_name='native-agent-stream' AND run_id=$1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?)
}

#[tokio::test]
async fn a_used_run_id_never_reaches_the_model_again() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base.clone());
    let count = || requests.lock().expect("request capture lock").len();
    let messages = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM scarlett_messages").fetch_one(&fx.pool)
    };
    for (index, (agent, route, memory)) in [
        ("workflow-builder", "generate", false),
        ("workflow-builder", "stream", false),
        ("code-agent", "generate", true),
        ("code-agent", "stream", true),
        ("code-agent", "network", true),
    ]
    .into_iter()
    .enumerate()
    {
        let run_id = format!("used-once-{index}");
        let mut body = execution_body();
        body["runId"] = json!(run_id);
        if memory {
            body["memory"] = json!({"thread":format!("thread-{index}"),"resource":"local"});
        }
        let path = format!("/api/agents/{agent}/{route}");
        let before = count();
        let (status, _, reply) = raw(&router, Method::POST, &path, Some(body.clone())).await?;
        assert!(
            route == "network" || status == StatusCode::OK,
            "{path}: {}",
            String::from_utf8_lossy(&reply)
        );
        let spent = count();
        assert!(spent > before, "{path} must reach the model once");
        let saved = messages().await?;

        let restarted = routed(router_for(&fx).await?, base.clone());
        let mut different = body.clone();
        different["messages"] = json!([{"role":"user","content":"something else"}]);
        if memory {
            different["memory"]["thread"] = json!(format!("other-thread-{index}"));
        }
        for (server, input) in [
            (&router, body.clone()),
            (&router, different.clone()),
            (&restarted, body.clone()),
            (&restarted, different),
        ] {
            for repeat in ["generate", "stream", "network"] {
                if repeat == "network" && !memory {
                    continue;
                }
                let (status, refused) = send(
                    server,
                    Method::POST,
                    &format!("/api/agents/{agent}/{repeat}"),
                    Some(input.clone()),
                )
                .await?;
                assert_eq!(
                    status,
                    StatusCode::CONFLICT,
                    "{path} then {repeat}: {refused}"
                );
                assert_eq!(refused, json!({"error":"Agent run already exists"}));
            }
        }
        assert_eq!(count(), spent, "{path} must not spend twice");
        assert_eq!(
            messages().await?,
            saved,
            "{path} must not save the turn twice"
        );
        assert!(
            !scarlett_runtime::pg::scarlett_memory::thread_exists(
                &fx.pool,
                &format!("other-thread-{index}"),
                "local",
            )
            .await?,
            "a refused run must not create a thread"
        );
        if route == "generate" {
            assert_eq!(
                journal_status(&fx.pool, &run_id).await?.as_deref(),
                Some("success")
            );
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_run_id_is_used_up_by_a_failed_model_call_but_not_by_an_invalid_request() -> TestResult {
    let fx = fixture().await?;
    let refusing = Router::new().route(
        "/v1/responses",
        post(|| async { (StatusCode::BAD_REQUEST, "refused") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let refusing_base = format!("http://{}/v1", listener.local_addr()?);
    let refusing_server = tokio::spawn(async move {
        let _ = axum::serve(listener, refusing).await;
    });
    let (base, requests, server) = provider().await?;
    let failing = routed(router_for(&fx).await?, refusing_base);
    let router = routed(router_for(&fx).await?, base);
    for route in ["generate", "stream"] {
        let path = format!("/api/agents/workflow-builder/{route}");
        let mut body = execution_body();
        body["runId"] = json!(format!("failed-{route}"));
        let (status, failed) = send(&failing, Method::POST, &path, Some(body.clone())).await?;
        assert!(status.is_server_error(), "{failed}");
        assert_eq!(
            journal_status(&fx.pool, &format!("failed-{route}"))
                .await?
                .as_deref(),
            Some("failed")
        );
        let (status, refused) = send(&router, Method::POST, &path, Some(body.clone())).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert!(requests.lock().expect("request capture lock").is_empty());

        body["runId"] = json!(format!("corrected-{route}"));
        let mut invalid = body.clone();
        invalid["activeTools"] = json!("not-a-list");
        let (status, rejected) = send(&router, Method::POST, &path, Some(invalid)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        let (status, _, reply) = raw(&router, Method::POST, &path, Some(body)).await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&reply)
        );
        requests.lock().expect("request capture lock").clear();
    }
    refusing_server.abort();
    server.abort();
    Ok(())
}

#[tokio::test]
async fn simultaneous_requests_with_one_run_id_call_the_model_once() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let count = || requests.lock().expect("request capture lock").len();
    for route in ["generate", "stream"] {
        let run_id = format!("simultaneous-{route}");
        let before = count();
        // Reads pass and inserts wait, so both requests find the id unused and race for the claim.
        let mut gate = fx.pool.begin().await?;
        sqlx::query("LOCK TABLE public.scarlett_workflow_snapshot IN SHARE MODE")
            .execute(&mut *gate)
            .await?;
        let start = |thread: &str| {
            let router = router.clone();
            let mut body = execution_body();
            body["runId"] = json!(run_id);
            body["memory"] = json!({"thread":format!("{run_id}-{thread}"),"resource":"local"});
            tokio::spawn(async move {
                raw(
                    &router,
                    Method::POST,
                    &format!("/api/agents/code-agent/{route}"),
                    Some(body),
                )
                .await
                .map(|(status, _, body)| (status, String::from_utf8_lossy(&body).into_owned()))
                .map_err(|error| error.to_string())
            })
        };
        let (first, second) = (start("a"), start("b"));
        timeout(Duration::from_secs(8), async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks
                     WHERE relation = 'public.scarlett_workflow_snapshot'::regclass AND NOT granted",
                )
                .fetch_one(&mut *gate)
                .await?;
                if waiting > 0 && (waiting == 2 || first.is_finished() || second.is_finished()) {
                    return Ok::<_, sqlx::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| format!("{route}: no competing claims reached the run fence"))??;
        assert_eq!(count(), before, "{route}: no model call before the claim");
        gate.rollback().await?;

        let mut replies = [first.await??, second.await??];
        replies.sort_by_key(|(status, _)| status.as_u16());
        let [(won, winner), (lost, loser)] = replies;
        assert_eq!(
            (won, lost),
            (StatusCode::OK, StatusCode::CONFLICT),
            "{winner} {loser}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&loser)?,
            json!({"error":"Agent run already exists"})
        );
        assert_eq!(count(), before + 1, "{route}: one run id is one model call");
        let threads: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT thread_id) FROM scarlett_messages WHERE starts_with(thread_id, $1)",
        )
        .bind(&run_id)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(threads, 1, "{route}: only the winner saves its turn");
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_storage_failure_before_any_model_call_leaves_the_run_id_free() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    for (route, table) in [
        ("stream", "scarlett_observational_memory"),
        ("network", "scarlett_messages"),
    ] {
        let run_id = format!("storage-{route}");
        let path = format!("/api/agents/code-agent/{route}");
        let mut body = execution_body();
        body["runId"] = json!(run_id);
        body["memory"] = json!({"thread":format!("thread-{route}"),"resource":"local"});
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD CONSTRAINT fixture_outage CHECK (false) NOT VALID"
        ))
        .execute(&fx.pool)
        .await?;
        let (status, failed) = send(&router, Method::POST, &path, Some(body.clone())).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
        assert!(requests.lock().expect("request capture lock").is_empty());
        assert_eq!(journal_status(&fx.pool, &run_id).await?, None);
        sqlx::query(&format!(
            "ALTER TABLE {table} DROP CONSTRAINT fixture_outage"
        ))
        .execute(&fx.pool)
        .await?;

        let (status, _, reply) = raw(&router, Method::POST, &path, Some(body)).await?;
        assert_ne!(
            status,
            StatusCode::CONFLICT,
            "{}",
            String::from_utf8_lossy(&reply)
        );
        assert!(
            !requests.lock().expect("request capture lock").is_empty(),
            "{route}"
        );
        requests.lock().expect("request capture lock").clear();
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_model_call_made_while_preparing_memory_uses_up_the_run_id() -> TestResult {
    let fx = fixture().await?;
    let calls = Arc::new(Mutex::new(0_usize));
    let counted = Arc::clone(&calls);
    let refusing = Router::new().route(
        "/v1/responses",
        post(move || {
            *counted.lock().expect("call count lock") += 1;
            async { (StatusCode::BAD_REQUEST, "refused") }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, refusing).await;
    });
    sqlx::query(
        "INSERT INTO memory_settings (id, org_id, user_id, observation_threshold, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', 'local', 2001, now(), now())",
    )
    .execute(&fx.pool)
    .await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = execution_body();
    body["runId"] = json!("observed-run");
    body["memory"] = json!({"thread":"observed-thread","resource":"local"});
    body["messages"] = json!([{"role":"user","content":"observe this sentence ".repeat(4000)}]);
    let path = "/api/agents/code-agent/stream";
    let (status, failed) = send(&router, Method::POST, path, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
    let spent = *calls.lock().expect("call count lock");
    assert!(spent > 0, "the observer must have called the model");
    let (status, refused) = send(&router, Method::POST, path, Some(body)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(*calls.lock().expect("call count lock"), spent);
    server.abort();
    Ok(())
}
