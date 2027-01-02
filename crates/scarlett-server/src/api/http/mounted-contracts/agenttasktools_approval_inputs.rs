use super::*;

#[tokio::test]
async fn suspended_stream_persists_the_resolved_read_only_setting() -> TestResult {
    let fx = fixture().await?;
    let (base, _, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    let project = uuid::Uuid::parse_str(V1_PROJECT)?;
    let workflow = scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL;
    for read_only in [false, true] {
        let run_id = format!("checkpoint-memory-policy-{read_only}");
        let thread = format!("checkpoint-memory-thread-{read_only}");
        let mut body = generate_body(Some((&thread, RESOURCE)));
        body["memory"]["readOnly"] = json!(read_only);
        body["memory"]["options"] = json!({"readOnly":!read_only});
        let image = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        body["messages"] = json!([{"role":"user","content":[
            {"type":"text","text":"Write a task"}, {"type":"image","image":image}
        ]}]);
        body["runId"] = json!(run_id);
        body["requireToolApproval"] = json!(true);
        let (status, _, bytes) = raw(&router, Method::POST, "/api/agents/code-agent/stream", Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
        let finish = std::str::from_utf8(&bytes)?.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| event["type"] == "finish")
            .ok_or("missing finish event")?;
        assert_eq!(finish["payload"]["finishReason"], "suspended");
        assert_eq!(finish["payload"]["response"]["threadId"], thread);
        assert_eq!(finish["payload"]["response"]["resourceId"], RESOURCE);
        let saved: Value = sqlx::query_scalar(
            "SELECT snapshot->'input' FROM scarlett_workflow_snapshot \
             WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'orgId'=$3 \
             AND snapshot->>'projectId'=$4",
        )
        .bind(workflow)
        .bind(run_id)
        .bind("local")
        .bind(project.to_string())
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(saved["memory"]["thread"], thread);
        assert_eq!(saved["memory"]["resource"], RESOURCE);
        assert_eq!(saved["memory"]["readOnly"], read_only);
        assert_eq!(saved["memory"]["options"]["readOnly"], read_only);
        assert_eq!(saved["messages"][0]["content"][1]["image"], image);
    }
    Ok(())
}
