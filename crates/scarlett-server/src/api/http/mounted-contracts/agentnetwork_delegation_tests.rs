use super::*;

use std::sync::{Arc, Mutex};

struct DelegationProvider {
    requests: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for DelegationProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn provider(router: Router, fail_child: bool) -> TestResult<(Router, DelegationProvider)> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let app = Router::new().route("/v1/responses", axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
        let captured = captured.clone();
        async move {
            let model = body["model"].clone();
            let streaming = body["stream"] == true;
            let input = body["input"].to_string();
            captured.lock().expect("fixture requests").push(body);
            if model == "gpt-4o" && fail_child {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            let text = if model == "gpt-4o" {
                "Child answer".to_owned()
            } else if input.contains("Delegated agent failed (HTTP 502)") {
                json!({"primitiveType":"none","primitiveId":"none","prompt":"","selectionReason":"Recovered"}).to_string()
            } else {
                json!({"primitiveType":"agent","primitiveId":"research","prompt":"Find references","selectionReason":"delegate"}).to_string()
            };
            let item = json!({"type":"message","role":"assistant","id":"answer","content":[{"type":"output_text","text":text}]});
            if streaming {
                let events = [
                    json!({"type":"response.output_item.added","item":{"type":"message","role":"assistant","id":"answer","content":[]}}),
                    json!({"type":"response.output_text.delta","item_id":"answer","output_index":0,"content_index":0,"delta":text}),
                    json!({"type":"response.output_item.done","item":item}),
                    json!({"type":"response.completed","response":{"id":"response","status":"completed","output":[item],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}}}),
                ];
                let body = events.iter().map(|event| format!("data: {event}\n\n")).collect::<String>();
                return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body).into_response();
            }
            axum::Json(json!({"id":"response","status":"completed","output":[item],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}})).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("fixture provider");
    });
    let router = router.layer(axum::Extension(crate::units::agent_generate::ProviderEndpointOverride {
        base,
        key: "fixture-key".to_owned(),
    }));
    Ok((router, DelegationProvider { requests, server }))
}

async fn fixture_with_child() -> TestResult<Fixture> {
    let fx = fixture().await?;
    seed_network_root(&fx.pool, json!({"research":{"id":"research"}})).await?;
    sqlx::query(r#"INSERT INTO scarlett_agents (id,status,"activeVersionId","authorId",visibility,"createdAt","updatedAt",org_id,project_id) VALUES ('research','published','research-v1','local','private',now(),now(),$1,$2)"#)
        .bind("local").bind(uuid::Uuid::parse_str(V1_PROJECT)?).execute(&fx.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id) VALUES ('research-v1','research',1,'Research','Find sources','{"provider":"openai","name":"gpt-4o"}',now(),$1,$2)"#)
        .bind("local").bind(uuid::Uuid::parse_str(V1_PROJECT)?).execute(&fx.pool).await?;
    Ok(fx)
}

async fn run(router: &Router, max_steps: usize) -> TestResult<Vec<Value>> {
    let (status, _, body) = timeout(Duration::from_secs(5), raw(
        router, Method::POST, &path(STORED_ROOT), Some(json!({
            "messages":"Find some sources","maxSteps":max_steps,
            "memory":{"thread":"net-thread-1","resource":"net-user-1"}
        })),
    )).await??;
    let body = std::str::from_utf8(&body)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]").map(serde_json::from_str).collect::<Result<_, _>>()?)
}

#[tokio::test]
async fn delegated_agent_uses_child_memory_under_the_callers_identity() -> TestResult {
    let fx = fixture_with_child().await?;
    let (router, provider) = provider(router_for(&fx).await?, false).await?;
    let events = run(&router, 1).await?;
    assert_eq!(events.last().ok_or("missing finish")?["payload"]["text"], "Child answer");
    let events = run(&router, 1).await?;
    assert_eq!(events.last().ok_or("missing finish")?["payload"]["text"], "Child answer");
    let threads = sqlx::query_scalar::<_, String>(r#"
        SELECT id FROM scarlett_threads WHERE "resourceId"='net-user-1-research' AND org_id=$1 AND project_id=$2 LIMIT 2
    "#).bind("local").bind(uuid::Uuid::parse_str(V1_PROJECT)?).fetch_all(&fx.pool).await?;
    assert_eq!(threads.len(), 1);
    let requests = provider.requests.lock().map_err(|_| "fixture request lock")?;
    let children: Vec<_> = requests.iter().filter(|request| request["model"] == "gpt-4o").collect();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0]["stream"], true);
    assert!(children[1]["input"].to_string().contains("Child answer"));
    Ok(())
}

#[tokio::test]
async fn delegation_hook_updates_the_child_instruction_context() -> TestResult {
    let fx = fixture_with_child().await?;
    sqlx::query("UPDATE scarlett_agent_versions SET instructions=$1 WHERE id='research-v1' AND org_id=$2 AND project_id=$3")
        .bind(json!([{"type":"prompt_block","content":"Specialty: {{specialty}}"}]))
        .bind("local").bind(uuid::Uuid::parse_str(V1_PROJECT)?).execute(&fx.pool).await?;
    let hook = crate::units::agent_generate::network::DelegationStart(Arc::new(|id, context| {
        context["specialty"] = json!(id);
        Ok(())
    }));
    let (router, provider) = provider(router_for(&fx).await?.layer(axum::Extension(hook)), false).await?;
    let events = run(&router, 1).await?;
    assert_eq!(events.last().ok_or("missing finish")?["payload"]["text"], "Child answer");
    let requests = provider.requests.lock().map_err(|_| "fixture request lock")?;
    let child = requests.iter().find(|request| request["model"] == "gpt-4o").ok_or("child request")?;
    assert!(child["input"].to_string().contains("Specialty: research"));
    Ok(())
}

#[tokio::test]
async fn final_delegation_failure_is_returned_as_a_network_result() -> TestResult {
    let fx = fixture_with_child().await?;
    let (router, provider) = provider(router_for(&fx).await?, true).await?;
    let events = run(&router, 1).await?;
    let finish = events.last().ok_or("missing finish")?;
    assert_eq!(finish["type"], "finish");
    assert_eq!(finish["payload"]["steps"][0]["result"]["error"], "Delegated agent failed (HTTP 502)");
    let requests = provider.requests.lock().map_err(|_| "fixture request lock")?;
    assert_eq!(requests.len(), 2);
    Ok(())
}

#[tokio::test]
async fn supervisor_recovers_in_its_next_turn_after_delegation_failure() -> TestResult {
    let fx = fixture_with_child().await?;
    let (router, provider) = provider(router_for(&fx).await?, true).await?;
    let events = run(&router, 2).await?;
    let finish = events.last().ok_or("missing finish")?;
    assert_eq!(finish["type"], "finish");
    assert_eq!(finish["payload"]["text"], "Recovered");
    assert_eq!(finish["payload"]["steps"][0]["result"]["error"], "Delegated agent failed (HTTP 502)");
    let requests = provider.requests.lock().map_err(|_| "fixture request lock")?;
    assert_eq!(requests.iter().map(|request| &request["model"]).collect::<Vec<_>>(),
        [&json!("gpt-4o-mini"), &json!("gpt-4o"), &json!("gpt-4o-mini")]);
    Ok(())
}
