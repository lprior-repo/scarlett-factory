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
async fn declining_a_network_call_finishes_the_selected_run_without_dispatch() -> TestResult {
    let fx = fixture().await?;
    crate::boot::initialize(&fx.pool).await.map_err(std::io::Error::other)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            output_text: r#"{"primitiveId":"file_stat","primitiveType":"tool","prompt":"{}","selectionReason":"inspect file"}"#,
        });
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::agent_generate::ProviderEndpointOverride { base, key: "fixture".into() },
    ));
    let run = "network-file-review";
    let (status, _, bytes) = raw(&router, Method::POST, &path("code-agent"), Some(json!({
        "messages":"Inspect the file", "model":"gpt-4o-mini", "runId":run, "maxSteps":1,
        "requireToolApproval":true, "memory":{"thread":run,"resource":"local"}
    }))).await?;
    server.abort();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    assert!(std::str::from_utf8(&bytes)?.contains("tool-call-approval"));
    let (status, _, bytes) = raw(&router, Method::POST, "/api/agents/code-agent/decline-network-tool-call",
        Some(json!({"runId":run,"threadId":run,"resourceId":"local","reason":"Keep the file private"}))).await?;
    let stream = std::str::from_utf8(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{stream}");
    assert!(!stream.contains("tool-execution-start"), "{stream}");
    let finish = stream.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|event| event["type"] == "finish").ok_or("missing finish")?;
    assert_eq!(finish["runId"], run);
    assert_eq!(finish["payload"]["steps"][0]["result"], json!({"approved":false,"error":"Keep the file private"}));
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
    let result = crate::units::agent_generate::approval::claim(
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
        Err(crate::units::agent_generate::approval::ClaimError::Missing)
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
        crate::units::agent_generate::ProviderEndpointOverride {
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
    let stale = crate::units::agent_generate::approval::claim(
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
    let mut stale_journal = crate::units::agent_lifecycle_runtime::Journal::open(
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
    let current = crate::units::agent_generate::approval::claim(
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
    let mut current_journal = crate::units::agent_lifecycle_runtime::Journal::open(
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
        crate::units::agent_generate::approval::mark_execution_started(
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
        crate::units::agent_generate::approval::mark_execution_started(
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
    let state = crate::units::agent_generate::approval::claim(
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
        crate::units::agent_generate::approval::mark_execution_started(
            &fx.pool, run_id, &claim, &tenant,
        ),
        crate::units::agent_generate::approval::mark_execution_started(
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
async fn saved_network_result_completes_after_interrupted_terminal_write() -> TestResult {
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
        crate::units::agent_generate::ProviderEndpointOverride {
            base,
            key: "fixture".into(),
        },
    ));
    let run_id = "network-restart";
    let route = format!("/api/agents/{STORED_ROOT}/network/approval");
    let input = json!({"messages":"List workflows","runId":run_id,"maxSteps":1,
        "memory":{"thread":run_id,"resource":"local"}});
    let (status, _, bytes) = raw(&router, Method::POST, &path(STORED_ROOT), Some(input)).await?;
    server.abort();
    assert_eq!(status, StatusCode::OK);
    assert!(std::str::from_utf8(&bytes)?.contains("tool-call-approval"));
    sqlx::query(
        "ALTER TABLE public.scarlett_workflow_run_entries ADD CONSTRAINT interrupt_terminal
         CHECK (run_id <> 'network-restart' OR payload->>'type' <> 'tool-execution-end')",
    ).execute(&fx.pool).await?;
    let input = approval_input(run_id);
    let (status, _, _) = raw(&router, Method::POST, &route, Some(input.clone())).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let result: Value = sqlx::query_scalar(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{claimExpiresAt}','0')
         WHERE run_id=$1 AND workflow_name='native-agent-generate-approval'
         RETURNING snapshot#>'{calls,0,executionResult,value}'",
    ).bind(run_id).fetch_one(&fx.pool).await?;
    assert!(result["workflows"].is_array(), "{result}");
    sqlx::query("ALTER TABLE public.scarlett_workflow_run_entries DROP CONSTRAINT interrupt_terminal")
        .execute(&fx.pool).await?;
    let (status, _, bytes) = raw(&router, Method::POST, &route, Some(input)).await?;
    let frame = std::str::from_utf8(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{frame}");
    assert!(!frame.contains("tool-execution-start"), "{frame}");
    let finish = frame.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|event| event["type"] == "finish").ok_or("missing finish")?;
    assert_eq!(finish["payload"]["steps"][0]["result"], result);
    let statuses: Vec<String> = sqlx::query_scalar(
        "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot WHERE run_id=$1
         AND workflow_name IN ('native-agent-stream','native-agent-generate-approval')",
    ).bind(run_id).fetch_all(&fx.pool).await?;
    assert_eq!(statuses, ["success"]);
    Ok(())
}
