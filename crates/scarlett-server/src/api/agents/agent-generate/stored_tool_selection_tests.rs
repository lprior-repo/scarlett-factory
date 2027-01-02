use super::*;

#[tokio::test]
async fn published_tool_edit_changes_the_next_generation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let agent = "stored-native-agent";
    let path = format!("/api/stored/agents/{agent}");

    for (index, tool) in [LIST_TOOL, "list-available-tools"].into_iter().enumerate() {
        let (status, edited) = send(
            &router,
            Method::PATCH,
            &path,
            Some(json!({"tools":{(tool):{"id":tool,"description":"Find available resources","inputSchema":"{\"type\":\"object\",\"properties\":{}}"}}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let version = edited["resolvedVersionId"]
            .as_str()
            .ok_or("missing version")?;
        let (status, activated) = send(
            &router,
            Method::POST,
            &format!("{path}/versions/{version}/activate"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{activated}");
        let (status, result) = generate(&router, agent, Value::Null).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["text"], ANSWER);
        let requests = provider.requests();
        assert_eq!(requests.len(), index + 1);
        let tools = requests[index]["tools"].as_array().ok_or("missing tools")?;
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], tool);
    }
    Ok(())
}
