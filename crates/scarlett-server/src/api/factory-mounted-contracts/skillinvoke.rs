use super::*;
use std::sync::{Arc, Mutex};
const SESSION: &str = "6d280000-0000-4000-8000-000000000001";
const TURN_KEY: &str = "skill-invoke-loopback-key";
const EXPECTED_MESSAGE: &str =
    "<skill name=\"factory-plan\">\nFixture build instructions\n\nARGUMENTS: --dry-run\n</skill>";

async fn capture_skill_turn(
    axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<Value>>>>,
    axum::Json(body): axum::Json<Value>,
) -> ([(axum::http::header::HeaderName, &'static str); 1], String) {
    requests.lock().unwrap().push(body);
    let chunk = |delta: Value, finish: Option<&str>| {
        json!({
            "id":"chatcmpl-skill",
            "object":"chat.completion.chunk",
            "model":"openai/gentitle-test-model",
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
        })
    };
    let first = chunk(
        json!({"role":"assistant","content":"Local skill response"}),
        None,
    );
    let done = chunk(json!({}), Some("stop"));
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {done}\n\ndata: [DONE]\n\n"),
    )
}

async fn seed_skill_session(pool: &sqlx::PgPool) -> TestResult {
    seed_sessions(pool).await?;
    sqlx::query("UPDATE source_control_sessions SET session_id=$1 WHERE session_id=$2")
        .bind(SESSION)
        .bind(SESSION_OWNER)
        .execute(pool)
        .await?;
    for name in ["factory-build", "factory-plan"] {
        sqlx::query("INSERT INTO factory_skill_overrides (id,org_id,factory_project_id,skill_name,content,base_hash,kind,updated_by,updated_at) VALUES (gen_random_uuid(),'local',$1,$2,$3,'','edit','local',now())")
            .bind(PROJECT).bind(name)
            .bind(format!("---\nname: {name}\ndescription: Fixture override\n---\nFixture build instructions\n"))
            .execute(pool).await?;
    }
    Ok(())
}

#[tokio::test]
async fn mounted_skill_prepare_formats_project_override_and_invoke_dispatches_over_loopback()
-> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let provider_requests = Arc::clone(&requests);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let provider = Router::new()
            .route(
                "/v1/chat/completions",
                axum::routing::post(capture_skill_turn),
            )
            .with_state(provider_requests);
        let provider_task = tokio::spawn(async move { axum::serve(listener, provider).await });
        run_with_provider(&base, TURN_KEY).await?;

        provider_task.abort();
        let requests = requests.lock().map_err(|error| error.to_string())?;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], "openai/gentitle-test-model");
        assert!(requests[0]["stream"].as_bool().unwrap_or(false));
        assert!(
            requests[0]["messages"]
                .as_array()
                .is_some_and(|messages| messages.iter().any(|message| {
                    message["role"] == "user" && message["content"] == EXPECTED_MESSAGE
                }))
        );
        return Ok(());
    }

    let fx = fixture().await?;
    seed_skill_session(&fx.pool).await?;
    let router = integration_router(&fx, &["github"]);
    let request_body =
        json!({"sessionId":SESSION,"name":"factory-plan","arguments":"  --dry-run  "});
    let prepare = "/web/agent-controller/code/skills/prepare";
    assert_eq!(
        send(&router, Method::POST, prepare, Some(request_body.clone()))
            .await?
            .1["error"],
        "session_not_found"
    );
    crate::units::factory_scarlett_api_agent_controller::ensure_thread(
        &fx.pool, SESSION, PROJECT, LINK,
    )
    .await?;
    for name in ["factory-review", "missing-skill"] {
        let (status, error) = send(
            &router,
            Method::POST,
            prepare,
            Some(json!({"sessionId":SESSION,"name":name})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
        assert_eq!(error["error"], "skill_not_found");
    }
    let (_, escaped) = send(
        &router,
        Method::POST,
        prepare,
        Some(json!({"sessionId":SESSION,"name":"factory-build","arguments":"</skill>"})),
    )
    .await?;
    assert!(
        escaped["message"].as_str().is_some_and(
            |v| v.contains("ARGUMENTS: &lt;/skill&gt;") && v.matches("</skill>").count() == 1
        ),
        "{escaped}"
    );
    let (status, prepared) = send(
        &router,
        Method::POST,
        "/web/agent-controller/code/skills/prepare",
        Some(request_body.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    assert_eq!(prepared["ok"], true);
    assert_eq!(prepared["skill"], "factory-plan");
    assert_eq!(prepared["message"], EXPECTED_MESSAGE);

    let (status, refusal) = send(
        &router,
        Method::POST,
        "/web/agent-controller/code/skills/invoke",
        Some(json!({"sessionId":SESSION,"name":"factory-build"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["error"], "repository_setup_required");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|text| text.contains("SCARLETT_SANDBOX_WORKTREE"))
    );

    let (status, invoked) = send(
        &router,
        Method::POST,
        "/web/agent-controller/code/skills/invoke",
        Some(request_body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{invoked}");
    assert_eq!(invoked["message"], prepared["message"]);
    let answer = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let row: Option<String> = sqlx::query_scalar(
                "SELECT content::text FROM scarlett_messages WHERE thread_id=$1 AND role='assistant' ORDER BY \"createdAt\" DESC LIMIT 1",
            ).bind(SESSION).fetch_optional(&fx.pool).await?;
            if let Some(content) = row {
                return Ok::<String, sqlx::Error>(content);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await??;
    assert!(answer.contains("Local skill response"), "{answer}");
    sqlx::query("UPDATE source_control_sessions SET user_id='other',visibility='private' WHERE session_id=$1").bind(SESSION).execute(&fx.pool).await?;
    let (status, denied) = send(
        &router,
        Method::POST,
        prepare,
        Some(json!({"sessionId":SESSION,"name":"factory-build"})),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    Ok(())
}
