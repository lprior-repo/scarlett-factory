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

#[tokio::test]
async fn repeated_agent_steps_of_one_workflow_run_each_reach_the_model() -> TestResult {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let fx = fixture().await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let provider = Router::new().route(
        "/v1/responses",
        axum::routing::post(move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({
                    "id":"response-1","status":"completed",
                    "output":[{"id":"message-1","type":"message","role":"assistant",
                        "content":[{"type":"output_text","text":"answer"}]}],
                    "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "workflow-loop-test".to_owned(),
        },
    ));
    let (status, agent) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(
            json!({"id":"loop-agent","name":"Loop agent","instructions":"Answer.",
            "model":{"provider":"openai","name":"gpt-4o-mini"}}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id":"agent-foreach",
            "inputSchema":{"type":"array"},
            "outputSchema":{"type":"array"},
            "graph":[{"type":"foreach","id":"each","opts":{"concurrency":1},
                "step":{"type":"agent","id":"ask","agentId":"loop-agent"}}]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    for action in ["create-run", "start"] {
        let body = if action == "start" {
            json!({"inputData":[{"prompt":"one"},{"prompt":"two"},{"prompt":"three"}]})
        } else {
            json!({})
        };
        let (status, reply) = send(
            &router,
            Method::POST,
            &format!("/api/workflows/agent-foreach/{action}?runId=loop-run"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    server.abort();
    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/workflows/agent-foreach/runs/loop-run",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "success", "{detail}");
    assert_eq!(
        detail["result"],
        json!([{"text":"answer"},{"text":"answer"},{"text":"answer"}])
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    Ok(())
}
