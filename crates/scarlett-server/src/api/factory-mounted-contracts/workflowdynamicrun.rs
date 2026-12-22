use super::*;

#[tokio::test]
async fn mounted_saved_workflow_start_executes_persisted_mapping_and_journals_result() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let definition = json!({
        "id": "mounted-dynamic-run-workflow",
        "inputSchema": {"type":"object", "properties":{"name":{"type":"string"}}, "required":["name"]},
        "outputSchema": {"type":"object", "properties":{"greeting":{"type":"string"}}, "required":["greeting"]},
        "graph": [
            {"type":"mapping", "id":"format-greeting", "mapConfig": json!({
                "greeting": {"template":"Hello, ${initData.name}!"}
            }).to_string()}
        ]
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(definition),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["id"], "mounted-dynamic-run-workflow");

    for (action, body) in [
        ("create-run", json!({})),
        ("start", json!({"inputData":{"name":"Ada"}})),
    ] {
        let (status, reply) = send(
            &router,
            Method::POST,
            &format!(
                "/api/workflows/mounted-dynamic-run-workflow/{action}?runId=mounted-dynamic-run-1"
            ),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/workflows/mounted-dynamic-run-workflow/runs/mounted-dynamic-run-1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], json!({"greeting":"Hello, Ada!"}));
    assert_eq!(
        detail["steps"]["format-greeting"]["output"],
        json!({"greeting":"Hello, Ada!"})
    );
    for (run_id, body) in [
        ("invalid-resource-type", json!({"resourceId":17})),
        ("invalid-extra-field", json!({"unexpected":true})),
        ("invalid-scorer-type", json!({"disableScorers":"yes"})),
    ] {
        let (status, invalid) = send(
            &router,
            Method::POST,
            &format!("/api/workflows/mounted-dynamic-run-workflow/create-run?runId={run_id}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        let (status, absent) = send(
            &router,
            Method::GET,
            &format!("/api/workflows/mounted-dynamic-run-workflow/runs/{run_id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{absent}");
    }
    let (status, invalid) = send(
        &router,
        Method::POST,
        "/api/workflows/mounted-dynamic-run-workflow/start",
        Some(json!({"inputData":{"name":42}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    let (status,tool) = send(&router, Method::POST,
        "/api/agents/code-agent/tools/run-workflow/execute",
        Some(json!({"data":{"workflowId":"mounted-dynamic-run-workflow","inputData":{"name":"Grace"}}}))).await?;
    assert_eq!(status, StatusCode::OK, "{tool}");
    assert_eq!(
        tool,
        json!({"status":"success","result":{"greeting":"Hello, Grace!"}})
    );
    Ok(())
}

#[tokio::test]
async fn prepared_workflow_reads_array_paths_context_and_real_failure_steps() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let map_config = json!({
        "message":{"template":"Hello, ${initData.name}!"},
        "firstTag":{"initData":true,"path":"tags.0"},
        "tagCount":{"template":"${initData.tags.length}"},
        "prefix":{"requestContextPath":"prefix"}
    })
    .to_string();
    let definition = json!({
        "id": "dynamic-array",
        "inputSchema": {"type":"object", "properties":{"name":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}}}, "required":["name","tags"]},
        "outputSchema": {"type":"object"},
        "graph": [{"type":"mapping", "id":"greet", "mapConfig":map_config}]
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(definition),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    for (id, tags) in [("ok", json!(["red", "blue"])), ("empty", json!([]))] {
        let base = "/api/workflows/dynamic-array";
        let (status, created) = send(
            &router,
            Method::POST,
            &format!("{base}/create-run?runId={id}"),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created, json!({"runId":id}));
        let (status, ack) = send(
            &router,
            Method::POST,
            &format!("{base}/start?runId={id}"),
            Some(json!({"inputData":{"name":"Ada","tags":tags},"requestContext":{"prefix":"Ms."}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{ack}");
        assert_eq!(ack, json!({"message":"Workflow run started"}));
        let (status, detail) =
            send(&router, Method::GET, &format!("{base}/runs/{id}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        if id == "ok" {
            assert_eq!(detail["status"], "success", "{detail}");
            assert_eq!(
                detail["result"],
                json!({"message":"Hello, Ada!","firstTag":"red","tagCount":"2","prefix":"Ms."})
            );
            assert_eq!(detail["steps"]["greet"]["output"], detail["result"]);
        } else {
            assert_eq!(detail["status"], "failed", "{detail}");
            assert_eq!(detail["error"]["stepId"], "greet");
            assert_eq!(detail["steps"]["greet"]["status"], "failed");
        }
    }
    Ok(())
}
