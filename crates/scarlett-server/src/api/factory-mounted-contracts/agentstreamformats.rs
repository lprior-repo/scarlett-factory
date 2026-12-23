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

async fn provider() -> TestResult<(String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>)> {
    provider_with_stream(COMPLETE).await
}

fn routed(router: Router, base: String) -> Router {
    router.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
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
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        valid["error"],
        "No model available: this run started without a controller session context, so no model selection could be resolved."
    );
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
                if waiting == 2 {
                    return Ok::<_, sqlx::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| format!("{route}: both requests must wait for the claim"))??;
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
