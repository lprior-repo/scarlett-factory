use super::*;
use crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride;

#[tokio::test]
async fn idle_stream_emits_only_this_runs_tasks_before_single_end_marker() -> TestResult {
    let fx = fixture().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider=Router::new().route("/v1/responses",axum::routing::post(||async{
 let delta=json!({"type":"response.output_text.delta","item_id":"message","delta":"Accepted"});
 let done=json!({"type":"response.completed","response":{"id":"idle","status":"completed","output":[{"id":"message","type":"message","role":"assistant","content":[{"type":"output_text","text":"Accepted"}]}],"usage":{"input_tokens":3,"output_tokens":1,"total_tokens":4}}});
 ([(header::CONTENT_TYPE,"text/event-stream")],format!("data: {delta}\n\ndata: {done}\n\n"))
 }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(ProviderEndpointOverride {
            base,
            key: "test-key".into(),
        }));
    for (id, route) in [("explicit", "stream-until-idle"), ("option", "stream")] {
        for (task, agent, task_run, resource, status) in [
            ("owned", "workflow-builder", id, None, "completed"),
            (
                "foreign",
                "workflow-builder",
                id,
                Some("private"),
                "completed",
            ),
            ("other", "code-agent", id, None, "failed"),
            ("still-running", "workflow-builder", id, None, "running"),
            (
                "other-run",
                "workflow-builder",
                "other-run",
                None,
                "completed",
            ),
        ] {
            sqlx::query(r#"INSERT INTO public.scarlett_background_tasks(id,tool_call_id,tool_name,agent_id,run_id,resource_id,status,args,result,retry_count,max_retries,timeout_ms,"createdAt") VALUES($1,$1,'archive',$2,$3,$4,$5,'{}',$6,0,1,2000,now())"#).bind(format!("{task}-{id}")).bind(agent).bind(task_run).bind(resource).bind(status).bind(json!({"receipt":task})).execute(&fx.pool).await?;
        }
        let mut input =
            json!({"runId":id,"messages":"archive","model":"openai/gpt-4o-mini","activeTools":[]});
        if route == "stream" {
            input["untilIdle"] = json!({"maxIdleMs":20});
        } else {
            input["maxIdleMs"] = json!(20);
        }
        let (status, _, bytes) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            raw(
                &router,
                Method::POST,
                &format!("/api/agents/workflow-builder/{route}"),
                Some(input),
            ),
        )
        .await??;
        let body = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Accepted"), "{body}");
        let events = body
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter(|s| *s != "[DONE]")
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let tasks = events
            .iter()
            .filter(|event| {
                event["type"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("background-task-"))
            })
            .collect::<Vec<_>>();
        assert_eq!(tasks.len(), 2, "{body}");
        assert!(
            tasks
                .iter()
                .any(|event| event["type"] == "background-task-completed"
                    && event["payload"]["result"]["receipt"] == "owned")
        );
        assert!(
            tasks
                .iter()
                .any(|event| event["type"] == "background-task-running"
                    && event["payload"]["taskId"] == format!("still-running-{id}"))
        );
        assert!(
            tasks
                .iter()
                .all(|event| event["payload"]["taskId"] != format!("other-run-{id}")),
            "task from another run was emitted: {body}"
        );
        assert_eq!(body.matches("data: [DONE]").count(), 1);
        assert!(body.ends_with("data: [DONE]\n\n"));
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn invalid_idle_deadlines_are_rejected_before_generation() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (route, input, field) in [
        (
            "stream-until-idle",
            json!({"messages":"hi","maxIdleMs":0}),
            "maxIdleMs",
        ),
        (
            "stream",
            json!({"messages":"hi","untilIdle":{"maxIdleMs":1.5}}),
            "untilIdle",
        ),
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/agents/workflow-builder/{route}"),
            Some(input),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["issues"][0]["field"], field);
    }
    Ok(())
}
