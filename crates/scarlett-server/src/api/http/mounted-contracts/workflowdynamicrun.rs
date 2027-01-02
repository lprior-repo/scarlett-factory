use super::*;

async fn workflow_fixture() -> TestResult<Fixture> {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    Ok(fx)
}

#[tokio::test]
async fn mounted_saved_workflow_start_executes_persisted_mapping_and_journals_result() -> TestResult
{
    let fx = workflow_fixture().await?;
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
        if action == "create-run" {
            let project: String = sqlx::query_scalar(
                "SELECT project_id FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 AND project_id = $3",
            )
            .bind("mounted-dynamic-run-workflow")
            .bind("mounted-dynamic-run-1")
            .bind(V1_PROJECT)
            .fetch_one(&fx.pool)
            .await?;
            assert_eq!(project, V1_PROJECT);
        }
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
    let events: Vec<Value> = sqlx::query_scalar(
        "SELECT e.record FROM public.scarlett_workflow_engine_events e
         JOIN public.scarlett_workflow_runs r USING (workflow_name, run_id)
         WHERE r.workflow_name = 'mounted-dynamic-run-workflow'
           AND r.run_id = 'mounted-dynamic-run-1'
           AND e.digest = r.header->>'scarlettDigest' ORDER BY e.seq",
    )
    .fetch_all(&fx.pool)
    .await?;
    let replayed = scarlett_runtime::workflow::replay::inspect(&events)?;
    assert_eq!(replayed["status"], "success");
    assert_eq!(replayed["result"], detail["result"]);
    for (run_id, body) in [
        ("invalid-resource-type", json!({"resourceId":17})),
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
    for (run_id, body) in [
        ("unknown-extra-field", json!({"unexpected":true})),
        ("unknown-input-data", json!({"inputData":{}})),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            &format!("/api/workflows/mounted-dynamic-run-workflow/create-run?runId={run_id}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created, json!({"runId":run_id}));
        let (status, detail) = send(
            &router,
            Method::GET,
            &format!("/api/workflows/mounted-dynamic-run-workflow/runs/{run_id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["status"], "pending");
    }
    let (status, invalid) = send(
        &router,
        Method::POST,
        "/api/workflows/mounted-dynamic-run-workflow/start",
        Some(json!({"inputData":{"name":42}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    let (status, tool) = super::agentworkflowmanagement::execute_approved_workflow_tool(
        &router, "/api/agents/code-agent/tools/run-workflow/execute", "run-mapping-contract",
        json!({"data":{"workflowId":"mounted-dynamic-run-workflow","inputData":{"name":"Grace"}}}),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{tool}");
    assert_eq!(
        tool,
        json!({"status":"success","result":{"greeting":"Hello, Grace!"}})
    );
    Ok(())
}

#[tokio::test]
async fn prepared_workflow_reads_array_paths_context_and_real_failure_steps() -> TestResult {
    let fx = workflow_fixture().await?;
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
async fn invalid_agent_loops_never_register_or_prepare_a_run() -> TestResult {
    let fx = workflow_fixture().await?;
    let router = router_for(&fx).await?;
    for metadata in [json!({}), json!({"scarlettEngine":"scarlett-v1"})] {
        let (status, reply) = send(
            &router,
            Method::POST,
            "/api/stored/workflows",
            Some(json!({
                "id":"agent-foreach", "metadata":metadata,
                "inputSchema":{"type":"array"}, "outputSchema":{"type":"array"},
                "graph":[{"type":"foreach","id":"each","opts":{"concurrency":1},
                    "step":{"type":"agent","id":"ask"}}]
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    }
    let (status, reply) = send(
        &router,
        Method::POST,
        "/api/workflows/agent-foreach/create-run?runId=loop-run",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    let any: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.scarlett_workflow_runs WHERE run_id='loop-run')",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(!any);
    Ok(())
}
