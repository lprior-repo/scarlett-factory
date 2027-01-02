use super::*;

#[tokio::test]
async fn reasoning_model_stream_remembers_prior_turn() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    sqlx::query(r#"UPDATE scarlett_agent_versions SET model = $1 WHERE id = 'ver-stored-native' AND org_id = $2 AND project_id = $3"#)
        .bind(json!({"provider":"openai","name":"o4-mini"}))
        .bind(scope.org_id()).bind(scope.project_id())
        .execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for prompt in ["Remember this first question.", "What did you answer before?"] {
        let response = send_raw(
            &router,
            Method::POST,
            "/api/agents/stored-native-agent/stream",
            Some(json!({"messages":prompt,"memory":{"resource":"reasoning-resource","thread":"reasoning-thread"}})),
        ).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = tokio::time::timeout(Duration::from_secs(5), axum::body::to_bytes(response.into_body(), 64 * 1024)).await??;
        let events = std::str::from_utf8(&bytes)?.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter(|line| *line != "[DONE]")
            .map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
        assert!(events.iter().any(|event| event["type"] == "text-delta" && event["payload"]["text"] == ANSWER), "{events:?}");
        assert!(events.iter().any(|event| event["type"] == "finish"), "{events:?}");
        assert!(!events.iter().any(|event| event["type"] == "error"), "{events:?}");
    }
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request["model"] == "o4-mini" && request["stream"] == true));
    let second = requests[1]["input"].to_string();
    assert!(second.contains("Remember this first question."), "{second}");
    assert!(second.contains(ANSWER), "{second}");
    assert!(second.contains("What did you answer before?"), "{second}");
    Ok(())
}
