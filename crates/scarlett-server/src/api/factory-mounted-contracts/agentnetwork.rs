use super::*;
use axum::{extract::State, response::IntoResponse};

const NETWORK_PATH: &str = "/api/agents/{agent}/network";
const NO_MEMORY: &str = "Memory is required for the agent network to function properly. Please configure memory for the agent.";

fn path(agent: &str) -> String {
    NETWORK_PATH.replace("{agent}", agent)
}

#[tokio::test]
async fn network_rejects_missing_agents_after_body_validation() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, invalid) = send(
        &router,
        Method::POST,
        &path("missing-agent"),
        Some(json!({"messages":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["error"], "Invalid request body");
    assert_eq!(invalid["issues"][0]["field"], "messages");

    let (status, missing) = send(
        &router,
        Method::POST,
        &path("missing-agent"),
        Some(json!({"messages":"task"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing,
        json!({"error":"Agent with id missing-agent not found"})
    );
    Ok(())
}

#[tokio::test]
async fn network_requires_configured_memory_for_agent_without_memory() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        &path("workflow-builder"),
        Some(json!({"messages":"task"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, json!({"error":NO_MEMORY}));
    Ok(())
}

#[tokio::test]
async fn code_agent_network_uses_builtin_memory_and_runs() -> TestResult {
    let fx = fixture().await?;
    crate::boot::initialize(&fx.pool)
        .await
        .map_err(std::io::Error::other)?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let provider_requests = std::sync::Arc::clone(&captured);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured,
            output_text: "```json\n{\"primitiveId\":\"none\",\"primitiveType\":\"none\",\"prompt\":\"\",\"selectionReason\":\"Complete\"}\n```",
        });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "network-code-agent".to_owned(),
        },
    ));
    let (selection_status, selection_body) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/model",
        Some(json!({"provider":"openai","modelId":"gpt-4o-mini"})),
    )
    .await?;
    assert_eq!(selection_status, StatusCode::OK, "{selection_body}");
    let (status, _, body) = raw(
        &router,
        Method::POST,
        &path("code-agent"),
        Some(json!({"messages":"task","runId":"code-network-run"})),
    )
    .await?;
    server.abort();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let stream = String::from_utf8(body.to_vec())?;
    assert!(stream.contains("Complete"), "{stream}");
    assert!(stream.contains("[DONE]"), "{stream}");
    let provider_requests = provider_requests
        .lock()
        .map_err(|_| "provider capture lock poisoned")?;
    assert_eq!(provider_requests.len(), 1);
    assert_eq!(provider_requests[0]["model"], "gpt-4o-mini");
    drop(provider_requests);
    let observe_path = format!("/api/agents/{}/observe", "code-agent");
    let (status, _, replay) = raw(
        &router,
        Method::POST,
        &observe_path,
        Some(json!({"runId":"code-network-run","offset":0})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&replay)
    );
    let replay = String::from_utf8(replay.to_vec())?;
    assert!(replay.contains("\"type\":\"start\""), "{replay}");
    assert!(replay.contains("\"type\":\"finish\""), "{replay}");
    let messages = scarlett_runtime::pg::scarlett_memory::list_messages(
        &fx.pool,
        "code-network-run",
        "local",
        0,
        10,
        scarlett_runtime::pg::scarlett_memory::Order::Asc,
    )
    .await?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["content"]["parts"][0]["text"], "task");
    assert_eq!(messages[1]["content"]["parts"][0]["text"], "Complete");
    let snapshot = sqlx::query_as::<_, (String, String, String, String, i32)>(
        "SELECT snapshot->>'agentId', snapshot->>'owner', snapshot->>'status', snapshot->>'threadId', (snapshot->>'count')::int FROM public.scarlett_workflow_snapshot WHERE workflow_name='native-agent-stream' AND run_id='code-network-run'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        snapshot,
        (
            "code-agent".to_owned(),
            "local".to_owned(),
            "success".to_owned(),
            "code-network-run".to_owned(),
            3
        )
    );
    let duplicate_thread = "code-network-duplicate-thread";
    let (duplicate_status, _) = send(
        &router,
        Method::POST,
        &path("code-agent"),
        Some(json!({"messages":"must not write","runId":"code-network-run","memory":{"thread":duplicate_thread,"resource":"local"}})),
    )
    .await?;
    assert_eq!(duplicate_status, StatusCode::CONFLICT);
    assert!(
        !scarlett_runtime::pg::scarlett_memory::thread_exists(&fx.pool, duplicate_thread, "local",)
            .await?
    );
    let entries = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name='native-agent-stream' AND run_id='code-network-run' AND kind='agent-event'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(entries, 3);
    let code_observe_path = "/api/agents/code-agent/observe";
    sqlx::query(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{owner}','\"another-user\"'::jsonb) WHERE workflow_name='native-agent-stream' AND run_id='code-network-run'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, _) = send(
        &router,
        Method::POST,
        code_observe_path,
        Some(json!({"runId":"code-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    sqlx::query(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{owner}','\"local\"'::jsonb) WHERE workflow_name='native-agent-stream' AND run_id='code-network-run'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, _, replay) = raw(
        &router,
        Method::POST,
        code_observe_path,
        Some(json!({"runId":"code-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let replay = String::from_utf8(replay.to_vec())?;
    assert!(replay.contains("\"type\":\"start\""), "{replay}");
    assert!(replay.contains("\"type\":\"finish\""), "{replay}");
    let (status, missing) = send(
        &router,
        Method::POST,
        code_observe_path,
        Some(json!({"runId":"missing-code-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], "Run not found");
    Ok(())
}

#[tokio::test]
async fn network_validates_body_memory_and_method() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        &path("workflow-builder"),
        Some(json!({"messages":"task","maxSteps":"many"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["field"], "maxSteps");

    let (status, body) = send(
        &router,
        Method::POST,
        &path("workflow-builder"),
        Some(json!({"messages":"task","memory":{"thread":"network-thread"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        "A resource ID is required when using memory. Provide memory.resource in the request body, or configure server auth with mapUserToResourceId to derive it from the authenticated user."
    );

    let (status, headers, body) =
        raw(&router, Method::GET, &path("workflow-builder"), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=UTF-8");
    assert_eq!(body, "404 Not Found");
    Ok(())
}

const STORED_ROOT: &str = "mounted-network-root";
const NETWORK_THREAD: &str = "mounted-network-thread";

#[tokio::test]
async fn public_network_cannot_dispatch_another_owners_attachments_or_create_memory() -> TestResult
{
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({"private-child":{"id":"private-child"}})).await?;
    sqlx::query(
        r#"UPDATE scarlett_agents SET "authorId"='other', visibility='public' WHERE id=$1"#,
    )
    .bind(STORED_ROOT)
    .execute(&fx.pool)
    .await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"do work","memory":{"thread":NETWORK_THREAD,"resource":"local"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        !scarlett_runtime::pg::scarlett_memory::thread_exists(&fx.pool, NETWORK_THREAD, "local")
            .await?
    );
    Ok(())
}

async fn seed_network_root(pool: &sqlx::PgPool, agents: Value) -> TestResult {
    crate::boot::initialize(pool)
        .await
        .map_err(std::io::Error::other)?;
    crate::units::parity::mastra::stored_scope::test_support::scope_raw_inserts(pool).await?;
    sqlx::query("INSERT INTO scarlett_agents (id,status,\"activeVersionId\",\"authorId\",visibility,\"createdAt\",\"updatedAt\",org_id,project_id) VALUES ($1,'published',$2,'local','private',now(),now(),$3,$4::uuid)")
        .bind(STORED_ROOT)
        .bind(format!("{STORED_ROOT}-v1"))
        .bind(crate::units::parity::mastra::stored_scope::test_support::ORG)
        .bind(crate::units::parity::mastra::stored_scope::test_support::PROJECT.to_string())
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_agent_versions (id,\"agentId\",\"versionNumber\",name,instructions,model,tools,agents,workflows,memory,\"createdAt\",org_id,project_id) VALUES ($1,$2,1,'Network root','Route the task','{\"provider\":\"openai\",\"name\":\"gpt-4o-mini\"}','{}',$3,'{}','{}',now(),$4,$5::uuid)")
        .bind(format!("{STORED_ROOT}-v1"))
        .bind(STORED_ROOT)
        .bind(agents)
        .bind(crate::units::parity::mastra::stored_scope::test_support::ORG)
        .bind(crate::units::parity::mastra::stored_scope::test_support::PROJECT.to_string())
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Clone)]
struct NetworkProviderState {
    captured: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    output_text: &'static str,
}

async fn route_network_provider(
    State(state): State<NetworkProviderState>,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    if let Ok(mut requests) = state.captured.lock() {
        requests.push(body);
    }
    axum::Json(json!({
        "id":"resp-network-contract",
        "output":[{"type":"message","id":"msg-network-contract","role":"assistant","content":[{"type":"output_text","text":state.output_text}]}],
        "status":"completed",
        "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
    })).into_response()
}

#[tokio::test]
async fn stored_agent_network_routes_through_generation_and_emits_sse() -> TestResult {
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({})).await?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured: std::sync::Arc::clone(&captured),
            output_text: r#"{"primitiveId":"none","primitiveType":"none","prompt":"","selectionReason":"No additional action is needed."}"#,
        });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "mounted-network-contract-key".to_owned(),
        },
    ));
    let (status, semantic_error) = send(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"Handle the request","runId":"mounted-network-missing-embedder","memory":{"thread":NETWORK_THREAD,"resource":"mounted-network-resource","options":{"semanticRecall":true}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{semantic_error}");
    assert_eq!(
        semantic_error["error"],
        "Semantic recall is on for this agent but no embedder is configured; turn off memory.config.options.semanticRecall to use it.",
    );
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"Handle the request","runId":"mounted-network-run","model":"openai/gpt-4o","memory":{"thread":NETWORK_THREAD,"resource":"mounted-network-resource"}})),
    ).await?;
    server.abort();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    assert!(stream.contains("No additional action is needed."));
    assert!(stream.contains("[DONE]"));
    let requests = captured
        .lock()
        .map_err(|_| "provider request lock poisoned")?;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], "gpt-4o");
    assert!(
        requests[0]["input"]
            .to_string()
            .contains("Handle the request"),
        "{}",
        requests[0]["input"]
    );
    drop(requests);
    let message_count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_messages WHERE thread_id=$1 AND \"resourceId\"=$2",
    )
    .bind(NETWORK_THREAD)
    .bind("mounted-network-resource")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(message_count, 2);
    let messages = scarlett_runtime::pg::scarlett_memory::list_messages(
        &fx.pool,
        NETWORK_THREAD,
        "mounted-network-resource",
        0,
        10,
        scarlett_runtime::pg::scarlett_memory::Order::Asc,
    )
    .await?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(
        messages[0]["content"]["parts"][0]["text"],
        "Handle the request"
    );
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(
        messages[1]["content"]["parts"][0]["text"],
        "No additional action is needed."
    );
    assert_eq!(messages[0]["resourceId"], "mounted-network-resource");
    assert_eq!(messages[1]["resourceId"], "mounted-network-resource");
    let foreign_thread = "foreign-network-thread";
    assert!(
        scarlett_runtime::pg::scarlett_memory::ensure_thread(
            &fx.pool,
            foreign_thread,
            "another-resource",
        )
        .await?
    );
    let (foreign_status, foreign_body) = send(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"foreign scope","runId":"mounted-network-foreign-run","memory":{"thread":foreign_thread,"resource":"mounted-network-resource"}})),
    )
    .await?;
    assert_eq!(foreign_status, StatusCode::NOT_FOUND, "{foreign_body}");
    assert!(
        scarlett_runtime::pg::scarlett_memory::thread_exists(
            &fx.pool,
            foreign_thread,
            "another-resource",
        )
        .await?
    );
    assert!(
        !scarlett_runtime::pg::scarlett_memory::thread_exists(
            &fx.pool,
            foreign_thread,
            "mounted-network-resource",
        )
        .await?
    );
    let foreign_messages = scarlett_runtime::pg::scarlett_memory::list_messages(
        &fx.pool,
        foreign_thread,
        "another-resource",
        0,
        10,
        scarlett_runtime::pg::scarlett_memory::Order::Asc,
    )
    .await?;
    assert!(foreign_messages.is_empty());
    let scoped_messages = scarlett_runtime::pg::scarlett_memory::list_messages(
        &fx.pool,
        NETWORK_THREAD,
        "mounted-network-resource",
        0,
        10,
        scarlett_runtime::pg::scarlett_memory::Order::Asc,
    )
    .await?;
    assert_eq!(scoped_messages.len(), 2);
    assert_eq!(
        scoped_messages[0]["content"]["parts"][0]["text"],
        "Handle the request"
    );
    assert_eq!(
        scoped_messages[1]["content"]["parts"][0]["text"],
        "No additional action is needed."
    );
    let observe_path = format!("/api/agents/{STORED_ROOT}/observe");
    let (status, headers, replay) = raw(
        &router,
        Method::POST,
        &observe_path,
        Some(json!({"runId":"mounted-network-run","offset":0})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&replay)
    );
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    let replay = String::from_utf8(replay.to_vec())?;
    assert!(replay.contains("\"type\":\"start\""), "{replay}");
    assert!(
        replay.contains("No additional action is needed."),
        "{replay}"
    );
    assert!(replay.contains("\"type\":\"finish\""), "{replay}");
    let snapshot = sqlx::query_as::<_, (String, String, String, String, String, i32)>(
        r#"SELECT snapshot->>'agentId', snapshot->>'owner', snapshot->>'status',
                  snapshot->>'resourceId', snapshot->>'threadId', (snapshot->>'count')::int
           FROM public.scarlett_workflow_snapshot
           WHERE workflow_name='native-agent-stream' AND run_id='mounted-network-run'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        snapshot,
        (
            STORED_ROOT.to_owned(),
            "local".to_owned(),
            "success".to_owned(),
            "mounted-network-resource".to_owned(),
            NETWORK_THREAD.to_owned(),
            3,
        )
    );
    let entry_count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name='native-agent-stream' AND run_id='mounted-network-run' AND kind='agent-event'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(entry_count, 3);
    let (status, _, replay_from_one) = raw(
        &router,
        Method::POST,
        &observe_path,
        Some(json!({"runId":"mounted-network-run","offset":1})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let replay_from_one = String::from_utf8(replay_from_one.to_vec())?;
    assert!(!replay_from_one.contains("\"type\":\"start\""));
    assert!(replay_from_one.contains("\"type\":\"routing-agent-end\""));
    sqlx::query(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{owner}','\"another-owner\"'::jsonb) WHERE workflow_name='native-agent-stream' AND run_id='mounted-network-run'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, denied) = send(
        &router,
        Method::POST,
        &observe_path,
        Some(json!({"runId":"mounted-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(denied, json!({"error":"Run not found"}));
    let unknown_observer = "/api/agents/missing-network-observer/observe";
    let (status, unknown) = send(
        &router,
        Method::POST,
        unknown_observer,
        Some(json!({"runId":"mounted-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    assert_eq!(
        unknown,
        json!({"error":"Agent with id missing-network-observer not found"})
    );
    sqlx::query(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{owner}','\"local\"'::jsonb) WHERE workflow_name='native-agent-stream' AND run_id='mounted-network-run'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, headers, restored_replay) = raw(
        &router,
        Method::POST,
        &observe_path,
        Some(json!({"runId":"mounted-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    let restored_replay = String::from_utf8(restored_replay.to_vec())?;
    assert!(restored_replay.contains("No additional action is needed."));
    assert!(restored_replay.contains("\"type\":\"finish\""));
    sqlx::query(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{agentId}','\"another-agent\"'::jsonb) WHERE workflow_name='native-agent-stream' AND run_id='mounted-network-run'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, _) = send(
        &router,
        Method::POST,
        &observe_path,
        Some(json!({"runId":"mounted-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let code_observe_path = "/api/agents/code-agent/observe";
    let (status, _) = send(
        &router,
        Method::POST,
        code_observe_path,
        Some(json!({"runId":"code-network-run","offset":0})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn network_approval_resumes_saved_selection_without_rerouting_or_replaying() -> TestResult {
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({})).await?;
    sqlx::query(
        r#"UPDATE scarlett_agent_versions SET tools=$1,"defaultOptions"=$2 WHERE "agentId"=$3"#,
    )
    .bind(json!({"catalog":{"id":"list-available-workflows"}}))
    .bind(json!({"requireToolApproval":true}))
    .bind(STORED_ROOT)
    .execute(&fx.pool)
    .await?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured: captured.clone(),
            output_text: r#"{"primitiveId":"catalog","primitiveType":"tool","prompt":"{}","selectionReason":"list workflows"}"#,
        });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "fixture".into(),
        },
    ));
    for decision in ["approve", "decline"] {
        let run_id = format!("network-{decision}");
        let (status,_,bytes)=raw(&router,Method::POST,&path(STORED_ROOT),Some(json!({"messages":"List workflows","runId":run_id,"maxSteps":1,"memory":{"thread":run_id,"resource":"local"}}))).await?;
        let body = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains("tool-call-approval") && !body.contains("tool-execution-start"),
            "{body}"
        );
        let (status, listing) = send(
            &router,
            Method::GET,
            &format!("/api/agents/{STORED_ROOT}/suspended-runs?threadId={run_id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert_eq!(
            listing["runs"][0]["toolCalls"][0]["toolName"], "list-available-workflows",
            "{listing}"
        );
        let route = format!("/api/agents/{STORED_ROOT}/network/approval");
        let input = json!({"runId":run_id,"threadId":run_id,"resourceId":"local","decision":decision,"reason":"no listing permitted"});
        for (key, value, expected) in [
            ("decision", "accept", StatusCode::BAD_REQUEST),
            ("threadId", "another-thread", StatusCode::NOT_FOUND),
        ] {
            let mut invalid = input.clone();
            invalid[key] = json!(value);
            assert_eq!(
                raw(&router, Method::POST, &route, Some(invalid)).await?.0,
                expected
            );
        }
        let (status, _, bytes) = raw(&router, Method::POST, &route, Some(input.clone())).await?;
        let result = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{result}");
        let finish = result
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .find(|event| event["type"] == "finish")
            .ok_or_else(|| format!("missing result: {result}"))?;
        let outcome = &finish["payload"]["steps"][0]["result"];
        if decision == "approve" {
            assert!(outcome["workflows"].is_array(), "{finish}");
        } else {
            assert_eq!(outcome["error"], "no listing permitted");
            assert!(!result.contains("tool-execution-start"));
        }
        assert!(
            !raw(&router, Method::POST, &route, Some(input))
                .await?
                .0
                .is_success()
        );
        let turns: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT role, content::jsonb #>> '{parts,0,text}' FROM scarlett_messages
               WHERE thread_id=$1 AND "resourceId"='local' ORDER BY role"#,
        )
        .bind(&run_id)
        .fetch_all(&fx.pool)
        .await?;
        assert_eq!(
            turns,
            [
                (
                    "assistant".to_owned(),
                    finish["payload"]["text"]
                        .as_str()
                        .ok_or("missing finish text")?
                        .to_owned()
                ),
                ("user".to_owned(), "List workflows".to_owned()),
            ],
        );
    }
    server.abort();
    assert_eq!(captured.lock().unwrap().len(), 2);
    Ok(())
}

fn approval_input(run_id: &str) -> Value {
    json!({"runId":run_id,"threadId":run_id,"resourceId":"local","decision":"approve","reason":"mounted concurrency"})
}

async fn seed_suspended_network_approval(pool: &sqlx::PgPool, run_id: &str) -> TestResult {
    seed_network_root(pool, json!({})).await?;
    let call = json!({"toolCallId":"mounted-approval-call","toolName":"list-available-workflows","args":{},"requiresApproval":true});
    let decision = json!({"primitiveId":"catalog","primitiveType":"tool","prompt":"{}","selectionReason":"list workflows"});
    let input =
        json!({"runId":run_id,"model":"gpt-4o-mini","memory":{"thread":run_id,"resource":"local"}});
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
           (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt","updatedAtZ")
           VALUES ('native-agent-generate-approval',$1,'local',$2,now(),now(),now())"#,
    )
    .bind(run_id)
    .bind(sqlx::types::Json(json!({
        "owner":"local","agentId":STORED_ROOT,"runId":run_id,"input":input,"stream":true,
        "round":1,"wire":null,"response":null,"calls":[call],"text":"","positions":[],
        "protected":[],"status":"suspended","claim":null,"orgId":"local","projectId":uuid::Uuid::nil().to_string(),
        "network":{"decision":decision,"results":[],"tool":"list-available-workflows"}
    })))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
           (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt","updatedAtZ")
           VALUES ('native-agent-stream',$1,'local',$2,now(),now(),now())"#,
    )
    .bind(run_id)
    .bind(sqlx::types::Json(json!({
        "agentId":STORED_ROOT,"owner":"local","status":"suspended","threadId":run_id,
        "resourceId":"local","count":0,"bytes":0,"epoch":0,
        "orgId":"local","projectId":uuid::Uuid::nil().to_string()
    })))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn foreign_project_cannot_claim_or_change_network_approval() -> TestResult {
    let fx = fixture().await?;
    let run_id = "network-foreign-project-approval";
    seed_suspended_network_approval(&fx.pool, run_id).await?;
    let input = approval_input(run_id);
    let foreign =
        scarlett_runtime::pg::memory_api::MemoryScope::new("local", uuid::Uuid::from_u128(2));
    let result = crate::units::factory_scarlett_api_agent_generate::approval::claim(
        &fx.pool,
        "local",
        STORED_ROOT,
        &input,
        true,
        &foreign,
    )
    .await;
    assert!(matches!(
        result,
        Err(crate::units::factory_scarlett_api_agent_generate::approval::ClaimError::Missing)
    ));
    let saved: Value = sqlx::query_scalar(
        "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name='native-agent-generate-approval' AND run_id=$1",
    )
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(saved["status"], json!("suspended"));
    assert_eq!(saved["claim"], Value::Null);
    assert_eq!(saved["calls"][0]["approved"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn concurrent_network_approvals_dispatch_the_tool_exactly_once() -> TestResult {
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({})).await?;
    sqlx::query(
        r#"UPDATE scarlett_agent_versions SET tools=$1,"defaultOptions"=$2 WHERE "agentId"=$3"#,
    )
    .bind(json!({"catalog":{"id":"list-available-workflows"}}))
    .bind(json!({"requireToolApproval":true}))
    .bind(STORED_ROOT)
    .execute(&fx.pool)
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            output_text: r#"{"primitiveId":"catalog","primitiveType":"tool","prompt":"{}","selectionReason":"list workflows"}"#,
        });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "fixture".into(),
        },
    ));
    let run_id = "network-concurrent-approval";
    let (status, _, body) = raw(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"List workflows","runId":run_id,"maxSteps":1,"memory":{"thread":run_id,"resource":"local"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("tool-call-approval"));
    let route = format!("/api/agents/{STORED_ROOT}/network/approval");
    let input = approval_input(run_id);
    let (first, second) = tokio::join!(
        raw(&router, Method::POST, &route, Some(input.clone())),
        raw(&router, Method::POST, &route, Some(input.clone()))
    );
    let (first, second) = (first?, second?);
    server.abort();
    assert_eq!(
        [first.0, second.0]
            .into_iter()
            .filter(|status| status.is_success())
            .count(),
        1,
        "first={} second={}",
        String::from_utf8_lossy(&first.2),
        String::from_utf8_lossy(&second.2)
    );
    let execution_starts: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM public.scarlett_workflow_run_entries
           WHERE workflow_name='native-agent-stream' AND run_id=$1 AND kind='agent-event'
             AND payload->>'type'='tool-execution-start'"#,
    )
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(execution_starts, 1);
    let execution_ends: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM public.scarlett_workflow_run_entries
           WHERE workflow_name='native-agent-stream' AND run_id=$1 AND kind='agent-event'
             AND payload->>'type'='tool-execution-end'"#,
    )
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(execution_ends, 1);
    Ok(())
}

#[tokio::test]
async fn takeover_fences_stale_claim_and_journal_epoch() -> TestResult {
    let fx = fixture().await?;
    let run_id = "network-stale-holder";
    seed_suspended_network_approval(&fx.pool, run_id).await?;
    let input = approval_input(run_id);
    let tenant = scarlett_runtime::pg::memory_api::MemoryScope::new("local", uuid::Uuid::nil());
    let stale = crate::units::factory_scarlett_api_agent_generate::approval::claim(
        &fx.pool,
        "local",
        STORED_ROOT,
        &input,
        true,
        &tenant,
    )
    .await
    .map_err(|error| format!("initial claim: {error}"))?;
    let stale_claim = stale.claim.clone().ok_or("missing initial claim")?;
    let mut stale_journal = crate::units::factory_agent_lifecycle_runtime::Journal::open(
        true,
        &fx.pool,
        STORED_ROOT,
        run_id,
        "local",
        Some(("local", run_id)),
        &tenant,
        &HeaderMap::new(),
    )
    .await
    .map_err(|_| "open stale journal")?;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot SET
           snapshot=jsonb_set(snapshot,'{claimExpiresAt}','0'::jsonb)
           WHERE workflow_name='native-agent-generate-approval' AND run_id=$1"#,
    )
    .bind(run_id)
    .execute(&fx.pool)
    .await?;
    let current = crate::units::factory_scarlett_api_agent_generate::approval::claim(
        &fx.pool,
        "local",
        STORED_ROOT,
        &input,
        true,
        &tenant,
    )
    .await
    .map_err(|error| format!("takeover claim: {error}"))?;
    let current_claim = current.claim.clone().ok_or("missing takeover claim")?;
    assert_ne!(stale_claim, current_claim);
    let mut current_journal = crate::units::factory_agent_lifecycle_runtime::Journal::open(
        true,
        &fx.pool,
        STORED_ROOT,
        run_id,
        "local",
        Some(("local", run_id)),
        &tenant,
        &HeaderMap::new(),
    )
    .await
    .map_err(|_| "open current journal")?;
    assert!(
        crate::units::factory_scarlett_api_agent_generate::approval::mark_execution_started(
            &fx.pool,
            run_id,
            &stale_claim,
            &tenant,
        )
        .await
        .is_err()
    );
    let mut stale_chunk = String::from("data: {\"type\":\"stale\"}\n\n");
    assert!(
        stale_journal
            .append(&mut stale_chunk, "running")
            .await
            .is_err()
    );
    let stale_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name='native-agent-stream' AND run_id=$1",
    )
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stale_events, 0);
    let execution_claim =
        crate::units::factory_scarlett_api_agent_generate::approval::mark_execution_started(
            &fx.pool,
            run_id,
            &current_claim,
            &tenant,
        )
        .await?;
    assert_ne!(execution_claim, current_claim);
    let mut current_chunk = String::from("data: {\"type\":\"current\"}\n\n");
    current_journal
        .append(&mut current_chunk, "running")
        .await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_execution_claims_allow_only_one_holder() -> TestResult {
    let fx = fixture().await?;
    let run_id = "network-concurrent-execution-claims";
    seed_suspended_network_approval(&fx.pool, run_id).await?;
    let input = approval_input(run_id);
    let tenant = scarlett_runtime::pg::memory_api::MemoryScope::new("local", uuid::Uuid::nil());
    let state = crate::units::factory_scarlett_api_agent_generate::approval::claim(
        &fx.pool,
        "local",
        STORED_ROOT,
        &input,
        true,
        &tenant,
    )
    .await
    .map_err(|error| format!("initial claim: {error}"))?;
    let claim = state.claim.ok_or("missing initial claim")?;
    let (first, second) = tokio::join!(
        crate::units::factory_scarlett_api_agent_generate::approval::mark_execution_started(
            &fx.pool, run_id, &claim, &tenant,
        ),
        crate::units::factory_scarlett_api_agent_generate::approval::mark_execution_started(
            &fx.pool, run_id, &claim, &tenant,
        )
    );
    let outcomes = [first, second];
    assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
    let winners: Vec<String> = outcomes.into_iter().filter_map(Result::ok).collect();
    assert_ne!(winners[0], claim);
    Ok(())
}

#[tokio::test]
async fn network_rejects_unattached_primitive_before_dispatch() -> TestResult {
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({})).await?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured: std::sync::Arc::clone(&captured),
            output_text: r#"{"primitiveId":"code-agent","primitiveType":"agent","prompt":"do it","selectionReason":"best fit"}"#,
        });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "mounted-network-contract-key".to_owned(),
        },
    ));
    let (status, body) = send(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"Handle the request","memory":{"thread":NETWORK_THREAD,"resource":"mounted-network-resource"}})),
    ).await?;
    server.abort();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        "Primitive code-agent is not attached to agent mounted-network-root"
    );
    let requests = captured
        .lock()
        .map_err(|_| "provider request lock poisoned")?;
    assert_eq!(requests.len(), 1);
    Ok(())
}

#[tokio::test]
async fn network_executes_attached_listing_child_and_workflow_in_order() -> TestResult {
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({"writer":{"id":"child"}})).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1, workflows=$2 WHERE "agentId"=$3"#)
        .bind(json!({"catalog":{"id":"list-available-workflows"}}))
        .bind(json!({"render":{"id":"package"}}))
        .bind(STORED_ROOT)
        .execute(&fx.pool)
        .await?;
    sqlx::query(r#"INSERT INTO scarlett_agents (id,status,"activeVersionId","authorId",visibility,"createdAt","updatedAt") VALUES ('child','published','child-v1','local','private',now(),now())"#).execute(&fx.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt") VALUES ('child-v1','child',1,'Writer','Write a headline',$1,now())"#).bind(json!({"provider":"openai","name":"gpt-4o"})).execute(&fx.pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider=Router::new().route("/v1/responses",axum::routing::post(|axum::Json(body):axum::Json<Value>|async move{
 let input=body["input"].to_string();
 let answer=if body["model"]=="gpt-4o"&&input.contains("Compose a title"){"Launch day".to_string()}
 else if input.contains("Launch day"){json!({"primitiveId":"render","primitiveType":"workflow","prompt":json!({"headline":"Launch day"}).to_string(),"selectionReason":"format"}).to_string()}
 else if input.contains("workflows") && input.contains("package") {json!({"primitiveId":"writer","primitiveType":"agent","prompt":"Compose a title","selectionReason":"write"}).to_string()}
 else {json!({"primitiveId":"catalog","primitiveType":"tool","prompt":"{}","selectionReason":"discover"}).to_string()};
 axum::Json(json!({"id":"resp-network","status":"completed","output":[{"type":"message","id":"answer","role":"assistant","content":[{"type":"output_text","text":answer}]}],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}}))
 }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "fixture-key".to_owned(),
        },
    ));
    let definition = json!({"id":"package","inputSchema":{"type":"object","properties":{"headline":{"type":"string"}}},"outputSchema":{"type":"object"},"graph":[{"type":"mapping","id":"wrap","mapConfig":json!({"title":{"template":"News: ${initData.headline}"}}).to_string()}]});
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(definition),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status,_,body)=raw(&router,Method::POST,&path(STORED_ROOT),Some(json!({"messages":"Write news","maxSteps":3,"memory":{"thread":"newsletter","resource":"owner","readOnly":true}}))).await?;
    server.abort();
    let text = std::str::from_utf8(&body)?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let finish = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|v| v["type"] == "finish")
        .ok_or_else(|| format!("no finish: {text}"))?;
    let steps = &finish["payload"]["steps"];
    assert_eq!(steps[0]["primitiveType"], "tool", "{text}");
    assert!(
        steps[0]["result"]["workflows"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == "package"))
    );
    assert_eq!(steps[1]["result"]["text"], "Launch day");
    assert_eq!(steps[2]["result"]["result"]["title"], "News: Launch day");
    assert!(
        !scarlett_runtime::pg::scarlett_memory::thread_exists(&fx.pool, "newsletter", "owner")
            .await?
    );
    Ok(())
}
