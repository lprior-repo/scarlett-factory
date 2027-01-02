use super::*;
use axum::{Json, extract::State, response::IntoResponse, routing::post};
use std::sync::{Arc, Mutex};

const MODEL: &str = "openai/gpt-4o-mini";
const THREAD: &str = "thread-task-tool";
const RESOURCE: &str = "resource-task-tool";
const WRITE: &str = r#"{"tasks":[{"content":"Verify persisted task","status":"pending","activeForm":"Verifying task"}]}"#;

#[path = "agenttasktools_storage.rs"]
mod storage_tests;

#[derive(Clone)]
struct ProviderState {
    requests: Arc<Mutex<Vec<Value>>>,
    tool: &'static str,
    arguments: &'static str,
    fail_continuation: bool,
    hold: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
}

impl Drop for ProviderServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct ProviderServer(tokio::task::JoinHandle<()>);

fn push_event(body: &mut String, event: Value) {
    body.push_str("data: ");
    body.push_str(&event.to_string());
    body.push_str("\n\n");
}

async fn mock_provider_response(
    State(state): State<ProviderState>,
    Json(request): Json<Value>,
) -> axum::response::Response {
    let continued = request["input"]
        .as_array()
        .is_some_and(|input| input.iter().any(is_result));
    let streaming = request["stream"] == true;
    let suspend_again = continued && !streaming && request["input"].as_array().is_some_and(|input| {
        input.iter().any(|item| item["content"][0]["text"] == approval_recovery::FOLLOW_UP_MESSAGE)
            && !input.iter().any(|item| item["type"] == "function_call_output" && item["call_id"] == "call-follow-up")
    });
    let held = request["input"].as_array().is_some_and(|input| {
        input
            .iter()
            .any(|item| item.to_string().contains("Hold thread admission"))
    });
    state
        .requests
        .lock()
        .expect("request capture lock")
        .push(request);
    if held && let Some(hold) = &state.hold {
        hold.0.notify_one();
        hold.1.notified().await;
    }
    if continued && state.fail_continuation {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let calls = if suspend_again {
        vec![json!({"id":"item-follow-up","type":"function_call","call_id":"call-follow-up","name":"task_check","arguments":"{}","status":"completed"})]
    } else if continued {
        vec![
            json!({"type":"message","id":"message-final","role":"assistant","content":[{"type":"output_text","text":"Task persisted"}]}),
        ]
    } else {
        vec![
            json!({"id":"item-task","type":"function_call","call_id":"call-task","name":state.tool,"arguments":state.arguments,"status":"completed"}),
        ]
    };
    if streaming {
        let mut body = String::new();
        for item in &calls {
            if item["type"] == "function_call" {
                push_event(
                    &mut body,
                    json!({"type":"response.output_item.added","output_index":0,"item":{"id":item["id"],"call_id":item["call_id"],"type":"function_call","name":item["name"],"arguments":"","status":"in_progress"}}),
                );
                push_event(
                    &mut body,
                    json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":item["id"],"delta":item["arguments"]}),
                );
                push_event(
                    &mut body,
                    json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":item["id"],"arguments":item["arguments"]}),
                );
                push_event(
                    &mut body,
                    json!({"type":"response.output_item.done","output_index":0,"item":item}),
                );
            } else {
                push_event(
                    &mut body,
                    json!({"type":"response.output_text.delta","item_id":item["id"],"delta":"Task persisted"}),
                );
            }
        }
        let response = json!({"id":if continued {"response-final"} else {"response-tool"},"status":"completed","output":calls,"usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}});
        push_event(
            &mut body,
            json!({"type":"response.completed","response":response}),
        );
        return axum::response::Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(body))
            .expect("SSE provider response");
    }
    Json(json!({
        "id": if continued { "response-final" } else { "response-tool" },
        "status":"completed",
        "output":calls,
        "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
    }))
    .into_response()
}

async fn mock_provider(
    tool: &'static str,
    arguments: &'static str,
) -> TestResult<(String, Arc<Mutex<Vec<Value>>>, ProviderServer)> {
    task_provider(tool, arguments, false).await
}

async fn task_provider(
    tool: &'static str,
    arguments: &'static str,
    fail_continuation: bool,
) -> TestResult<(String, Arc<Mutex<Vec<Value>>>, ProviderServer)> {
    start_task_provider(tool, arguments, fail_continuation, None).await
}

async fn start_task_provider(
    tool: &'static str,
    arguments: &'static str,
    fail_continuation: bool,
    hold: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
) -> TestResult<(String, Arc<Mutex<Vec<Value>>>, ProviderServer)> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/responses", post(mock_provider_response))
        .with_state(ProviderState {
            requests: Arc::clone(&requests),
            tool,
            arguments,
            fail_continuation,
            hold,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, requests, ProviderServer(server)))
}

fn routed(router: Router, base: String) -> Router {
    router.layer(axum::Extension(
        crate::units::agent_generate::ProviderEndpointOverride {
            base,
            key: "mounted-task-tool-key".to_owned(),
        },
    ))
}

fn generate_body(memory: Option<(&str, &str)>) -> Value {
    let mut body = json!({
        "messages":[{"role":"user","content":"Write a task"}],
        "model":MODEL,
        "activeTools":["task_write","task_check"]
    });
    if let Some((thread, resource)) = memory {
        body["memory"] = json!({"thread":thread,"resource":resource});
    }
    body
}

fn stream_body(memory: Option<(&str, &str)>) -> Value {
    let mut body = generate_body(memory);
    body["stream"] = json!(true);
    body
}

fn is_result(item: &Value) -> bool {
    item["type"] == "function_call_output" && item["call_id"] == "call-task"
}

fn assert_provider_continuation(requests: &Mutex<Vec<Value>>) -> TestResult<Value> {
    let requests = requests.lock().expect("request capture lock");
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        let names: Vec<_> = request["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names.contains(&"task_write") && names.contains(&"task_check"),
            "{names:?}"
        );
    }
    let output = requests[1]["input"]
        .as_array()
        .expect("provider input")
        .iter()
        .find(|item| is_result(item))
        .expect("result from task tool");
    Ok(serde_json::from_str(
        output["output"].as_str().expect("tool result JSON"),
    )?)
}

async fn stored_tasks(fx: &Fixture) -> TestResult<Option<Value>> {
    Ok(sqlx::query_scalar(
        r#"SELECT value FROM scarlett_thread_state WHERE "threadId" = $1 AND "type" = 'task' AND org_id = 'local' AND project_id = $2"#,
    )
    .bind(THREAD)
    .bind(uuid::Uuid::parse_str(V1_PROJECT)?)
    .fetch_optional(&fx.pool)
    .await?)
}

#[tokio::test]
async fn task_write_persists_and_reads_back_for_the_selected_project() -> TestResult {
    let fx = fixture().await?;
    seed_thread(&fx).await?;
    let scope = scarlett_runtime::pg::memory_api::MemoryScope::new(
        "local",
        uuid::Uuid::parse_str(V1_PROJECT)?,
    );
    let written = crate::units::scarlett_task_store::answer(
        &fx.pool, &scope, THREAD, crate::units::scarlett_task_tools::TaskTool::Write,
        &serde_json::from_str::<Value>(WRITE)?,
    ).await;
    assert_eq!(written["isError"], false, "{written}");
    let read = crate::units::scarlett_task_store::answer(
        &fx.pool, &scope, THREAD, crate::units::scarlett_task_tools::TaskTool::Check, &json!({}),
    ).await;
    assert_eq!(read["tasks"], written["tasks"]);
    assert_eq!(stored_tasks(&fx).await?, Some(written["tasks"].clone()));
    Ok(())
}

#[tokio::test]
async fn task_state_cannot_be_read_or_replaced_by_another_project() -> TestResult {
    let fx = fixture().await?;
    let original = seed_older_task(&fx).await?;
    let other = scarlett_runtime::pg::memory_api::MemoryScope::new("local", uuid::Uuid::new_v4());
    let check = crate::units::scarlett_task_store::answer(
        &fx.pool, &other, THREAD, crate::units::scarlett_task_tools::TaskTool::Check, &json!({}),
    ).await;
    assert_eq!(check["tasks"], json!([]));
    let write = crate::units::scarlett_task_store::answer(
        &fx.pool, &other, THREAD, crate::units::scarlett_task_tools::TaskTool::Write,
        &serde_json::from_str::<Value>(WRITE)?,
    ).await;
    assert_eq!(write["isError"], true);
    assert_eq!(stored_tasks(&fx).await?, Some(original));
    Ok(())
}

async fn seed_thread(fx: &Fixture) -> TestResult {
    let scope = scarlett_runtime::pg::memory_api::MemoryScope::new(
        "local",
        uuid::Uuid::parse_str(V1_PROJECT)?,
    );
    assert!(scarlett_runtime::pg::memory_api::ensure_thread(&fx.pool, &scope, THREAD, RESOURCE).await?);
    Ok(())
}

async fn seed_older_task(fx: &Fixture) -> TestResult<Value> {
    seed_thread(fx).await?;
    let tasks = json!([{
        "id":"legacy-task","content":"Read old task","status":"pending","activeForm":"Reading old task"
    }]);
    sqlx::query(
        r#"INSERT INTO scarlett_thread_state
        ("threadId", type, value, "createdAt", "updatedAt", org_id, project_id)
        VALUES ($1, 'task', $2, now(), now(), 'local', $3)"#,
    )
    .bind(THREAD)
    .bind(&tasks)
    .bind(uuid::Uuid::parse_str(V1_PROJECT)?)
    .execute(&fx.pool)
    .await?;
    Ok(tasks)
}

#[tokio::test]
async fn code_agent_generate_executes_task_write_and_persists_task_store() -> TestResult {
    let fx = fixture().await?;
    seed_thread(&fx).await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(generate_body(Some((THREAD, RESOURCE)))),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], "Task persisted");
    let output = assert_provider_continuation(&requests)?;
    assert_eq!(output["isError"], false);
    let stored = stored_tasks(&fx).await?.expect("task state");
    assert_eq!(stored[0]["content"], "Verify persisted task");
    assert_eq!(output["tasks"], stored);
    Ok(())
}

#[tokio::test]
async fn code_agent_stream_executes_task_write_and_persists_task_store() -> TestResult {
    let fx = fixture().await?;
    seed_thread(&fx).await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/code-agent/stream",
        Some(stream_body(Some((THREAD, RESOURCE)))),
    )
    .await?;

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let events = String::from_utf8(bytes.to_vec())?;
    assert!(events.contains("Verify persisted task"), "{events}");
    assert!(events.contains("Task persisted"), "{events}");
    let output = assert_provider_continuation(&requests)?;
    assert_eq!(output["isError"], false);
    let stored = stored_tasks(&fx).await?.expect("task state");
    assert_eq!(stored[0]["content"], "Verify persisted task");
    assert_eq!(output["tasks"], stored);
    Ok(())
}

#[tokio::test]
async fn code_agent_task_check_reads_existing_plain_thread_key() -> TestResult {
    let fx = fixture().await?;
    let tasks = seed_older_task(&fx).await?;
    let (base, requests, _server) = mock_provider("task_check", "{}").await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(generate_body(Some((THREAD, RESOURCE)))),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(assert_provider_continuation(&requests)?["tasks"], tasks);
    Ok(())
}

#[tokio::test]
async fn foreign_resource_cannot_read_or_write_task_state() -> TestResult {
    let fx = fixture().await?;
    let tasks = seed_older_task(&fx).await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);

    for (path, tool, read_only) in [
        ("generate", "task_check", true),
        ("generate", "task_write", false),
        ("stream", "task_check", true),
        ("stream", "task_write", false),
    ] {
        let mut body = generate_body(Some((THREAD, "another-resource")));
        body["memory"]["readOnly"] = json!(read_only);
        body["activeTools"] = json!([tool]);
        let (status, response) = send(
            &router,
            Method::POST,
            &format!("/api/agents/code-agent/{path}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    }
    assert_eq!(stored_tasks(&fx).await?, Some(tasks));
    assert!(requests.lock().expect("provider capture").is_empty());
    Ok(())
}

#[tokio::test]
async fn code_agent_task_routes_preserve_missing_memory_errors() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(generate_body(None)),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
    assert!(
        response["error"]
            .as_str()
            .expect("error")
            .contains("requires a threadId")
    );
    let (status, _, events) = raw(
        &router,
        Method::POST,
        "/api/agents/code-agent/stream",
        Some(stream_body(None)),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&events).contains("MEMORY_THREAD_ID_REQUIRED"));
    assert!(requests.lock().expect("provider capture").is_empty());
    Ok(())
}

#[tokio::test]
async fn task_write_with_invalid_arguments_returns_tool_error_and_final_text() -> TestResult {
    for path in ["generate", "stream"] {
        let fx = fixture().await?;
        let (base, requests, _server) = mock_provider("task_write", "{}").await?;
        let router = routed(router_for(&fx).await?, base);
        let (status, _, bytes) = raw(
            &router,
            Method::POST,
            &format!("/api/agents/code-agent/{path}"),
            Some(generate_body(Some((THREAD, RESOURCE)))),
        )
        .await?;
        let response = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::OK, "{response}");
        assert!(response.contains("Task persisted"), "{response}");
        let output = assert_provider_continuation(&requests)?;
        assert!(
            output["error"]
                .as_str()
                .expect("tool error")
                .contains("tasks"),
            "{output}"
        );
        assert_eq!(stored_tasks(&fx).await?, None);
    }
    Ok(())
}

#[path = "agentapprovalrecovery.rs"]
mod approval_recovery;

async fn audit_task_writes(fx: &Fixture) -> TestResult {
    sqlx::raw_sql(
        r#"CREATE TABLE task_write_audit (thread_id text NOT NULL);
           CREATE FUNCTION audit_task_write() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               INSERT INTO task_write_audit VALUES (NEW."threadId");
               RETURN NEW;
           END;
           $$;
           CREATE TRIGGER audit_task_write AFTER INSERT OR UPDATE ON scarlett_thread_state
           FOR EACH ROW WHEN (NEW.type = 'task') EXECUTE FUNCTION audit_task_write();"#,
    )
    .execute(&fx.pool)
    .await?;
    Ok(())
}

fn approval_binding(body: &str) -> TestResult<Value> {
    let call = serde_json::from_str::<Value>(body).ok()
        .map(|result| result["suspendPayload"]["requireToolApproval"].clone())
        .or_else(|| body.lines().filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| event["type"] == "tool-call-approval")
            .map(|event| event["payload"].clone()))
        .ok_or("missing pending call")?;
    call.get("approvalBinding").filter(|value| value.is_object()).cloned().ok_or_else(|| "missing approval binding".into())
}

async fn approval_round_trip(path: &str, approved: bool) -> TestResult {
    let fx = fixture().await?;
    audit_task_writes(&fx).await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = generate_body(Some((THREAD, RESOURCE)));
    body["requireToolApproval"] = json!(true);
    body["runId"] = json!("review-task-write");
    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        &format!("/api/agents/code-agent/{path}"),
        Some(body),
    )
    .await?;
    let response = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(
        response.contains(r#""finishReason":"suspended""#),
        "{response}"
    );
    assert!(response.contains("call-task"), "{response}");
    assert_eq!(stored_tasks(&fx).await?, None);
    assert_eq!(requests.lock().expect("provider capture").len(), 1);

    let action = if approved { "approve" } else { "decline" };
    let suffix = if path == "generate" { "-generate" } else { "" };
    let route = format!("/api/agents/code-agent/{action}-tool-call{suffix}");
    let decision = json!({"runId":"review-task-write","toolCallId":"call-task","approvalBinding":approval_binding(&response)?});
    for (input, field, received) in [
        (json!({}), "runId", "undefined"),
        (
            json!({"runId":1,"toolCallId":"call-task"}),
            "runId",
            "number",
        ),
        (
            json!({"runId":"review-task-write"}),
            "toolCallId",
            "undefined",
        ),
        (
            json!({"runId":"review-task-write","toolCallId":false}),
            "toolCallId",
            "boolean",
        ),
    ] {
        let (status, error) = send(&router, Method::POST, &route, Some(input)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["error"], "Invalid request body");
        assert_eq!(error["issues"][0]["field"], field);
        assert_eq!(
            error["issues"][0]["message"],
            format!("Invalid input: expected string, received {received}")
        );
    }
    for (input, message) in [
        (
            json!({"runId":"","toolCallId":"call-task"}),
            "Run id is required",
        ),
        (
            json!({"runId":"review-task-write","toolCallId":""}),
            "Tool call id is required",
        ),
    ] {
        let (status, error) = send(&router, Method::POST, &route, Some(input)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["error"], message);
    }
    let mut foreign = decision.clone();
    foreign["threadId"] = json!(THREAD);
    foreign["resourceId"] = json!("other-resource");
    let (status, error) = send(&router, Method::POST, &route, Some(foreign)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(stored_tasks(&fx).await?, None);

    sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{owner}','\"another-user\"'::jsonb) WHERE run_id=$1")
        .bind("review-task-write")
        .execute(&fx.pool)
        .await?;
    let (status, error) = send(&router, Method::POST, &route, Some(decision.clone())).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{owner}','\"local\"'::jsonb) WHERE run_id=$1")
        .bind("review-task-write")
        .execute(&fx.pool)
        .await?;

    let (status, _, bytes) = raw(&router, Method::POST, &route, Some(decision.clone())).await?;
    let response = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(response.contains("Task persisted"), "{response}");
    let output = assert_provider_continuation(&requests)?;
    if approved {
        assert_eq!(output["isError"], false, "{output}");
        assert_eq!(stored_tasks(&fx).await?, Some(output["tasks"].clone()));
    } else {
        assert_eq!(output["error"], "Tool call was not approved by the user");
        assert_eq!(stored_tasks(&fx).await?, None);
    }

    let (status, error) = send(&router, Method::POST, &route, Some(decision)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(requests.lock().expect("provider capture").len(), 2);
    let writes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM task_write_audit WHERE thread_id=$1")
            .bind(THREAD)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(writes, i64::from(approved));
    Ok(())
}

#[tokio::test]
async fn concurrent_approvals_execute_the_tool_exactly_once() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = generate_body(Some((THREAD, RESOURCE)));
    body["requireToolApproval"] = json!(true);
    body["runId"] = json!("concurrent-review-task-write");
    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/code-agent/stream",
        Some(body),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(String::from_utf8_lossy(&bytes).contains("call-task"));
    let decision = json!({"runId":"concurrent-review-task-write","toolCallId":"call-task","approvalBinding":approval_binding(std::str::from_utf8(&bytes)?)?});
    let route = "/api/agents/code-agent/approve-tool-call";
    let (first, second) = tokio::join!(
        raw(&router, Method::POST, route, Some(decision.clone())),
        raw(&router, Method::POST, route, Some(decision))
    );
    let (first, second) = (first?, second?);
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
    let requests = requests.lock().expect("request capture lock");
    assert_eq!(requests.len(), 2);
    let executions = requests
        .iter()
        .flat_map(|request| request["input"].as_array().into_iter().flatten())
        .filter(|item| is_result(item))
        .count();
    assert_eq!(executions, 1);
    drop(requests);
    assert!(stored_tasks(&fx).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn generate_task_approval_executes_once_and_decline_does_not_execute() -> TestResult {
    approval_round_trip("generate", true).await?;
    approval_round_trip("generate", false).await
}

#[tokio::test]
async fn stream_task_approval_executes_once_and_decline_does_not_execute() -> TestResult {
    approval_round_trip("stream", true).await?;
    approval_round_trip("stream", false).await
}

async fn reload_thread(router: &Router) -> TestResult<Value> {
    let (status, history) = send(
        router,
        Method::GET,
        &format!("/api/memory/threads/{THREAD}/messages?resourceId={RESOURCE}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{history}");
    Ok(history)
}

#[tokio::test]
async fn read_only_memory_does_not_change_tasks_or_transcript() -> TestResult {
    let fx = fixture().await?;
    let tasks = seed_older_task(&fx).await?;
    for path in ["generate", "stream"] {
        let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
        let router = routed(router_for(&fx).await?, base);
        let mut body = generate_body(Some((THREAD, RESOURCE)));
        body["memory"]["options"] = json!({"readOnly":true});
        let (status, _, bytes) = raw(
            &router,
            Method::POST,
            &format!("/api/agents/code-agent/{path}"),
            Some(body),
        )
        .await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(
            assert_provider_continuation(&requests)?["error"],
            "Task memory is read-only"
        );
        assert_eq!(stored_tasks(&fx).await?, Some(tasks.clone()));
        assert_eq!(reload_thread(&router).await?["total"], 0);
    }
    Ok(())
}

#[tokio::test]
async fn generate_provider_failure_persists_completed_task_call_and_result_once() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, _server) = task_provider("task_write", WRITE, true).await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(generate_body(Some((THREAD, RESOURCE)))),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{response}");
    let output = assert_provider_continuation(&requests)?;
    assert_eq!(stored_tasks(&fx).await?, Some(output["tasks"].clone()));

    assert_saved_task_call(&router_for(&fx).await?, &output).await
}

async fn assert_saved_task_call(router: &Router, output: &Value) -> TestResult {
    let history = reload_thread(router).await?;
    assert_eq!(history["messages"][0]["role"], "user", "{history}");
    let tools: Vec<_> = history["messages"]
        .as_array()
        .expect("history messages")
        .iter()
        .filter(|message| message["role"] == "assistant")
        .flat_map(|message| message["content"]["parts"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "tool-invocation")
        .collect();
    assert_eq!(tools.len(), 1, "{history}");
    let invocation = &tools[0]["toolInvocation"];
    assert_eq!(invocation["toolCallId"], "call-task", "{invocation}");
    assert_eq!(invocation["toolName"], "task_write", "{invocation}");
    assert_eq!(
        invocation["result"]["tasks"], output["tasks"],
        "{invocation}"
    );
    Ok(())
}

#[path = "agenttasktools_approval_inputs.rs"]
mod approval_inputs;

async fn suspend_task(router: &Router, path: &str, run: &str, mut body: Value) -> TestResult<Value> {
    body["runId"] = json!(run);
    body["requireToolApproval"] = json!(true);
    let (status, _, bytes) = raw(
        router,
        Method::POST,
        &format!("/api/agents/code-agent/{path}"),
        Some(body),
    )
    .await?;
    let response = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(
        response.contains(r#""finishReason":"suspended""#),
        "{response}"
    );
    approval_binding(&response)
}

fn task_decision_route(path: &str, approve: bool) -> String {
    let action = if approve { "approve" } else { "decline" };
    let suffix = if path == "generate" { "-generate" } else { "" };
    format!("/api/agents/code-agent/{action}-tool-call{suffix}")
}

#[tokio::test]
async fn policy_refusal_restores_the_pending_approval_without_executing() -> TestResult {
    use crate::units::stored_agents::tool_policy::ToolPolicy;
    for path in ["generate", "stream"] {
        let fx = fixture().await?;
        let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
        let router = routed(router_for(&fx).await?, base);
        let binding = suspend_task(
            &router,
            path,
            "policy-changed",
            generate_body(Some((THREAD, RESOURCE))),
        )
        .await?;
        let checkpoint = "SELECT snapshot FROM scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id='policy-changed'";
        let workflow = scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL;
        let before: Value = sqlx::query_scalar(checkpoint)
            .bind(workflow)
            .fetch_one(&fx.pool)
            .await?;
        let route = task_decision_route(path, true);
        let decision = json!({"runId":"policy-changed","toolCallId":"call-task","approvalBinding":binding});
        let disabled = router.clone().layer(axum::Extension(ToolPolicy::Disabled));
        let (status, error) = send(&disabled, Method::POST, &route, Some(decision.clone())).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert_eq!(error["error"], "Tool no longer available");
        let after: Value = sqlx::query_scalar(checkpoint)
            .bind(workflow)
            .fetch_one(&fx.pool)
            .await?;
        assert_eq!(before, after);
        assert_eq!(stored_tasks(&fx).await?, None);
        assert_eq!(requests.lock().expect("provider capture").len(), 1);

        let set_model = "UPDATE scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{input,model}',$2) WHERE workflow_name=$1 AND run_id='policy-changed'";
        sqlx::query(set_model)
            .bind(workflow)
            .bind(json!("removed-provider/model"))
            .execute(&fx.pool)
            .await?;
        let (status, error) = send(&router, Method::POST, &route, Some(decision.clone())).await?;
        assert!(!status.is_success(), "{error}");
        sqlx::query(set_model)
            .bind(workflow)
            .bind(&before["input"]["model"])
            .execute(&fx.pool)
            .await?;
        let after: Value = sqlx::query_scalar(checkpoint)
            .bind(workflow)
            .fetch_one(&fx.pool)
            .await?;
        assert_eq!(before, after);
        assert_eq!(stored_tasks(&fx).await?, None);
        assert_eq!(requests.lock().expect("provider capture").len(), 1);

        let (status, _, bytes) = raw(&router, Method::POST, &route, Some(decision.clone())).await?;
        let response = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::OK, "{response}");
        assert!(response.contains("Task persisted"), "{response}");
        let output = assert_provider_continuation(&requests)?;
        assert_eq!(stored_tasks(&fx).await?, Some(output["tasks"].clone()));
        assert_saved_task_call(&router, &output).await?;
        let (status, error) = send(&router, Method::POST, &route, Some(decision)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
        assert_eq!(requests.lock().expect("provider capture").len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn failed_approved_provider_continuation_saves_task_and_settles_claim() -> TestResult {
    for path in ["generate", "stream"] {
        let fx = fixture().await?;
        let (base, requests, _server) = task_provider("task_write", WRITE, true).await?;
        let router = routed(router_for(&fx).await?, base);
        let binding = suspend_task(
            &router,
            path,
            "failed-approved-write",
            generate_body(Some((THREAD, RESOURCE))),
        )
        .await?;
        let route = task_decision_route(path, true);
        let decision = json!({"runId":"failed-approved-write","toolCallId":"call-task","approvalBinding":binding});
        let (status, _, bytes) = raw(&router, Method::POST, &route, Some(decision.clone())).await?;
        let response = String::from_utf8_lossy(&bytes);
        if path == "generate" {
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{response}");
        } else {
            assert_eq!(status, StatusCode::OK, "{response}");
            assert!(response.contains(r#""type":"error""#), "{response}");
        }
        let output = assert_provider_continuation(&requests)?;
        assert_eq!(stored_tasks(&fx).await?, Some(output["tasks"].clone()));
        assert_saved_task_call(&router, &output).await?;

        let (status, error) = send(&router, Method::POST, &route, Some(decision)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
        assert_saved_task_call(&router, &output).await?;
        assert_eq!(requests.lock().expect("provider capture").len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn read_only_fresh_thread_allows_both_decisions_but_refuses_foreign_owner() -> TestResult {
    for path in ["generate", "stream"] {
        for approved in [true, false] {
            let fx = fixture().await?;
            let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
            let router = routed(router_for(&fx).await?, base);
            let mut body = generate_body(Some((THREAD, RESOURCE)));
            body["memory"]["options"] = json!({"readOnly":true});
            let binding = suspend_task(&router, path, "read-only-fresh", body.clone()).await?;
            let route = task_decision_route(path, approved);
            let decision = json!({"runId":"read-only-fresh","toolCallId":"call-task","approvalBinding":binding});
            let (status, _, bytes) = raw(&router, Method::POST, &route, Some(decision)).await?;
            let response = String::from_utf8_lossy(&bytes);
            assert_eq!(status, StatusCode::OK, "{response}");
            assert!(response.contains("Task persisted"), "{response}");
            let output = assert_provider_continuation(&requests)?;
            let expected = if approved {
                "Task memory is read-only"
            } else {
                "Tool call was not approved by the user"
            };
            assert_eq!(output["error"], expected);
            assert_eq!(stored_tasks(&fx).await?, None);
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE id=$1)")
                    .bind(THREAD)
                    .fetch_one(&fx.pool)
                    .await?;
            assert!(!exists);

            let binding = suspend_task(&router, path, "read-only-foreign", body).await?;
            sqlx::query(r#"INSERT INTO scarlett_threads (id,"resourceId",org_id,project_id,"createdAt","updatedAt") VALUES ($1,'other-resource','local',$2::uuid,now(),now())"#)
                .bind(THREAD).bind(V1_PROJECT).execute(&fx.pool).await?;
            let decision = json!({"runId":"read-only-foreign","toolCallId":"call-task","approvalBinding":binding});
            let (status, error) = send(&router, Method::POST, &route, Some(decision)).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
            assert_eq!(requests.lock().expect("provider capture").len(), 3);
        }
    }
    Ok(())
}

#[tokio::test]
async fn approval_contending_with_active_thread_keeps_its_pending_decision() -> TestResult {
    for path in ["generate", "stream"] {
        let fx = fixture().await?;
        let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        let (base, requests, _server) =
            start_task_provider("task_write", WRITE, false, Some(hold.clone())).await?;
        let router = routed(router_for(&fx).await?, base);
        let body = generate_body(Some((THREAD, RESOURCE)));
        let binding = suspend_task(&router, path, "pending-a", body.clone()).await?;
        let mut active = body;
        active["messages"][0]["content"] = json!("Hold thread admission");
        active["memory"]["options"] = json!({"readOnly":true});
        let active_router = router.clone();
        let busy = tokio::spawn(async move {
            suspend_task(&active_router, path, "active-b", active)
                .await
                .map_err(|error| error.to_string())
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.0.notified()).await?;

        let route = task_decision_route(path, true);
        let decision = json!({"runId":"pending-a","toolCallId":"call-task","approvalBinding":binding});
        let answer = send(&router, Method::POST, &route, Some(decision.clone())).await;
        hold.1.notify_one();
        busy.await??;
        let (status, error) = answer?;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert_eq!(stored_tasks(&fx).await?, None);

        let (status, _, bytes) = raw(&router, Method::POST, &route, Some(decision.clone())).await?;
        let response = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::OK, "{response}");
        assert!(response.contains("Task persisted"), "{response}");
        let output: Value = {
            let requests = requests.lock().expect("provider capture");
            assert_eq!(requests.len(), 3);
            let result = requests[2]["input"]
                .as_array()
                .expect("provider input")
                .iter()
                .find(|item| is_result(item))
                .expect("tool result");
            serde_json::from_str(result["output"].as_str().expect("tool result JSON"))?
        };
        assert_eq!(stored_tasks(&fx).await?, Some(output["tasks"].clone()));
        assert_saved_task_call(&router, &output).await?;
        let (status, error) = send(&router, Method::POST, &route, Some(decision)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
        assert_eq!(requests.lock().expect("provider capture").len(), 3);
    }
    Ok(())
}

#[tokio::test]
async fn generate_task_tools_reject_non_responses_providers_without_running_them() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base);
    for model in [
        "anthropic/claude-sonnet-4-6",
        "openrouter/openai/gpt-4o-mini",
    ] {
        let mut body = generate_body(Some((THREAD, RESOURCE)));
        body["model"] = json!(model);
        let (status, response) = send(
            &router,
            Method::POST,
            "/api/agents/code-agent/generate",
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{model}: {response}");
    }
    assert!(requests.lock().expect("provider capture").is_empty());
    Ok(())
}
