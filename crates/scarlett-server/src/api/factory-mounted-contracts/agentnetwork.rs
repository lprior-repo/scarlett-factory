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
async fn network_reports_memory_resolution_failure_for_code_agent() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        &path("code-agent"),
        Some(json!({"messages":"task","memory":{"thread":"network-thread","resource":"local"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, json!({"error":"Agent memory could not be resolved"}));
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
    sqlx::query(r#"UPDATE scarlett_agents SET "authorId"='other', visibility='public' WHERE id=$1"#)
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

async fn ensure_agent_tables(pool: &sqlx::PgPool) -> TestResult {
    for ddl in [
        "CREATE TABLE IF NOT EXISTS scarlett_agents (id TEXT PRIMARY KEY,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,visibility TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_agent_versions (id TEXT PRIMARY KEY,\"agentId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,instructions TEXT NOT NULL,model JSONB NOT NULL,\"modelList\" JSONB,tools JSONB,\"defaultOptions\" JSONB,workflows JSONB,agents JSONB,\"integrationTools\" JSONB,\"toolProviders\" JSONB,\"inputProcessors\" JSONB,\"outputProcessors\" JSONB,memory JSONB,scorers JSONB,\"mcpClients\" JSONB,\"requestContextSchema\" JSONB,workspace JSONB,skills JSONB,\"skillsFormat\" TEXT,durable JSONB,browser JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
    ] {
        sqlx::query(ddl).execute(pool).await?;
    }
    Ok(())
}

async fn seed_network_root(pool: &sqlx::PgPool, agents: Value) -> TestResult {
    ensure_agent_tables(pool).await?;
    sqlx::query("INSERT INTO scarlett_agents (id,status,\"activeVersionId\",\"authorId\",visibility,\"createdAt\",\"updatedAt\") VALUES ($1,'published',$2,'local','private',now(),now())")
        .bind(STORED_ROOT)
        .bind(format!("{STORED_ROOT}-v1"))
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_agent_versions (id,\"agentId\",\"versionNumber\",name,instructions,model,tools,agents,workflows,memory,\"createdAt\") VALUES ($1,$2,1,'Network root','Route the task','{\"provider\":\"openai\",\"name\":\"gpt-4o-mini\"}','{}',$3,'{}','{}',now())")
        .bind(format!("{STORED_ROOT}-v1"))
        .bind(STORED_ROOT)
        .bind(agents)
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
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        &path(STORED_ROOT),
        Some(json!({"messages":"Handle the request","runId":"mounted-network-run","memory":{"thread":NETWORK_THREAD,"resource":"mounted-network-resource"}})),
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
    assert_eq!(requests[0]["model"], "gpt-4o-mini");
    drop(requests);
    let message_count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_messages WHERE thread_id=$1 AND \"resourceId\"=$2",
    )
    .bind(NETWORK_THREAD)
    .bind("mounted-network-resource")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(message_count, 2);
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
        let route = format!("/api/agents/{STORED_ROOT}/{decision}-network-tool-call");
        let input = json!({"runId":run_id,"reason":"no listing permitted"});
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
    }
    server.abort();
    assert_eq!(captured.lock().unwrap().len(), 2);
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
