use serde_json::json;
use uuid::Uuid;

use crate::e2e_support::{Call, Caller, Stack};

use super::expect;

async fn insert_legacy_task(
    stack: &Stack,
    id: &str,
    status: &str,
    suspended: bool,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO public.scarlett_background_tasks
         (id, tool_call_id, tool_name, agent_id, run_id, thread_id, resource_id, status,
          args, result, suspend_payload, retry_count, max_retries, timeout_ms,
          \"createdAt\", \"createdAtZ\", \"suspendedAt\", \"suspendedAtZ\")
         VALUES ($1, 'surface-call', 'surfaceTool', 'surface-agent', 'surface-run',
                 'surface-thread', 'surface-resource', $2,
                 '{\"city\":\"Paris\"}', '{\"answer\":\"Paris\"}', '{\"prompt\":\"continue\"}',
                 1, 3, 5000, '2026-03-01', '2026-03-01T10:00:00Z',
                 CASE WHEN $3 THEN '2026-03-02' END,
                 CASE WHEN $3 THEN '2026-03-02T11:00:00Z' END)",
    )
    .bind(id)
    .bind(status)
    .bind(suspended)
    .execute(stack.pool())
    .await?;
    Ok(())
}

fn scoped_id(project: Uuid, id: &str) -> String {
    format!(
        "schedules:{}:{}:{id}",
        "local"
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        project.simple()
    )
}

async fn insert_scoped_task(
    stack: &Stack,
    project: Uuid,
    id: &str,
    status: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO public.scarlett_background_tasks
         (id, org_id, project_id, tool_call_id, tool_name, agent_id, run_id, thread_id,
          resource_id, status, args, result, suspend_payload, retry_count, max_retries,
          timeout_ms, \"createdAt\", \"createdAtZ\", \"suspendedAt\", \"suspendedAtZ\")
         VALUES ($1, 'local', $2, 'scoped-call', 'scopedTool', 'scoped-agent', 'scoped-run',
                 'scoped-thread', 'scoped-resource', $3, '{\"city\":\"Paris\"}',
                 NULL, '{\"prompt\":\"continue\"}', 0, 2, 5000,
                 '2026-03-01', '2026-03-01T10:00:00Z', '2026-03-02', '2026-03-02T11:00:00Z')",
    )
    .bind(scoped_id(project, id))
    .bind(project)
    .bind(status)
    .execute(stack.pool())
    .await?;
    Ok(())
}

fn task_fields(call: &Call) -> anyhow::Result<()> {
    expect(call, 200, "get background task")?;
    anyhow::ensure!(
        call.json["toolCallId"].as_str().is_some()
            && call.json["toolName"].as_str().is_some()
            && call.json["agentId"].as_str().is_some()
            && call.json["runId"].as_str().is_some()
            && call.json["args"].is_object()
            && call.json["createdAt"].as_str().is_some()
            && call.json["retryCount"].is_number()
            && call.json["maxRetries"].is_number()
            && call.json["timeoutMs"].is_number(),
        "task fields missing: {}",
        call.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn background_task_legacy_reads_are_opt_in() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = Caller::local();
    insert_legacy_task(&stack, "surface-hidden", "completed", false).await?;

    let listed = stack.get(&caller, "/api/background-tasks").await?;
    expect(&listed, 200, "list without opt in")?;
    anyhow::ensure!(
        listed.json["tasks"].as_array().is_some_and(Vec::is_empty) && listed.json["total"] == 0,
        "unconfigured reads must not expose stored tasks: {}",
        listed.text
    );
    expect(
        &stack
            .get(&caller, "/api/background-tasks/surface-hidden")
            .await?,
        404,
        "get without opt in",
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn background_task_legacy_list_get_filters_and_stream() -> anyhow::Result<()> {
    let stack = Stack::start_with(vec![(
        "SCARLETT_BACKGROUND_TASK_READS".to_owned(),
        "yes".to_owned(),
    )])
    .await?;
    let caller = Caller::local();
    insert_legacy_task(&stack, "surface-suspended", "suspended", true).await?;
    insert_legacy_task(&stack, "surface-completed", "completed", false).await?;

    let listed = stack.get(&caller, "/api/background-tasks").await?;
    expect(&listed, 200, "list tasks")?;
    anyhow::ensure!(
        listed.json["total"] == 2
            && listed.json["tasks"]
                .as_array()
                .is_some_and(|tasks| tasks.len() == 2),
        "stored tasks missing from list: {}",
        listed.text
    );

    let filtered = stack
        .get(&caller, "/api/background-tasks?status=suspended")
        .await?;
    expect(&filtered, 200, "filter by status")?;
    anyhow::ensure!(
        filtered.json["total"] == 1 && filtered.json["tasks"][0]["id"] == "surface-suspended",
        "status filter returned the wrong tasks: {}",
        filtered.text
    );

    let agent = stack
        .get(
            &caller,
            "/api/background-tasks?agentId=surface-agent&page=1&perPage=1",
        )
        .await?;
    expect(&agent, 200, "filter by agent with pagination")?;
    anyhow::ensure!(
        agent.json["total"] == 2
            && agent.json["tasks"]
                .as_array()
                .is_some_and(|tasks| tasks.len() == 1),
        "pagination did not apply: {}",
        agent.text
    );
    expect(
        &stack
            .get(&caller, "/api/background-tasks?status=not-a-status")
            .await?,
        400,
        "invalid status filter",
    )?;
    expect(
        &stack
            .get(&caller, "/api/background-tasks?page=invalid")
            .await?,
        400,
        "invalid page",
    )?;

    let task = stack
        .get(&caller, "/api/background-tasks/surface-suspended")
        .await?;
    task_fields(&task)?;
    anyhow::ensure!(
        task.json["id"] == "surface-suspended" && task.json["args"]["city"] == "Paris",
        "seeded task id/value missing: {}",
        task.text
    );
    anyhow::ensure!(
        task.json["id"] == "surface-suspended"
            && task.json["status"] == "suspended"
            && task.json["toolName"] == "surfaceTool"
            && task.json["toolCallId"] == "surface-call"
            && task.json["agentId"] == "surface-agent"
            && task.json["runId"] == "surface-run"
            && task.json["threadId"] == "surface-thread"
            && task.json["resourceId"] == "surface-resource"
            && task.json["args"]["city"] == "Paris"
            && task.json["result"]["answer"] == "Paris"
            && task.json["suspendPayload"]["prompt"] == "continue"
            && task.json["retryCount"] == 1
            && task.json["maxRetries"] == 3
            && task.json["timeoutMs"] == 5000
            && task.json["createdAt"] == "2026-03-01T10:00:00.000Z"
            && task.json["suspendedAt"] == "2026-03-02T11:00:00.000Z",
        "task fields did not round trip: {}",
        task.text
    );
    expect(
        &stack
            .get(&caller, "/api/background-tasks/never-existed")
            .await?,
        404,
        "missing task",
    )?;

    let resumed = stack
        .post(
            &caller,
            "/api/background-tasks/surface-suspended/resume",
            &json!({"resumeData":{"answer":"Paris"}}),
        )
        .await?;
    expect(&resumed, 404, "legacy resume remains disabled")?;
    expect(
        &stack
            .get(&caller, "/api/background-tasks/surface-suspended")
            .await?,
        200,
        "legacy failed resume read",
    )?;

    let client = rig_reqwest::reqwest::Client::builder().no_proxy().build()?;
    let response = client
        .get(format!("{}/api/background-tasks/stream", stack.base()))
        .header("accept", "text/event-stream")
        .timeout(std::time::Duration::from_millis(500))
        .send()
        .await?;
    anyhow::ensure!(
        response.status() == 200
            && response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                == Some("text/event-stream"),
        "stream did not answer as SSE: {:?}",
        response.headers()
    );
    let stalled = response.bytes().await;
    anyhow::ensure!(
        stalled.as_ref().is_err_and(|error| error.is_timeout()),
        "legacy stream must stay open: {stalled:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn background_task_project_list_get_resume_and_isolation() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("surface-background").await?;
    let other = stack.project("surface-background-other").await?;
    let owner = Caller::project(project);
    let stranger = Caller::project(other);
    insert_scoped_task(&stack, project, "surface-suspended", "suspended").await?;
    insert_scoped_task(&stack, project, "surface-running", "running").await?;

    let listed = stack.get(&owner, "/api/background-tasks").await?;
    expect(&listed, 200, "list scoped tasks")?;
    anyhow::ensure!(
        listed.json["total"] == 2
            && listed.json["tasks"].as_array().is_some_and(|tasks| {
                tasks.iter().any(|task| task["id"] == "surface-suspended")
                    && tasks.iter().any(|task| task["id"] == "surface-running")
            }),
        "scoped tasks missing or physical ids leaked: {}",
        listed.text
    );

    let task = stack
        .get(&owner, "/api/background-tasks/surface-suspended")
        .await?;
    task_fields(&task)?;
    anyhow::ensure!(
        task.json["id"] == "surface-suspended" && task.json["args"]["city"] == "Paris",
        "seeded task id/value missing: {}",
        task.text
    );
    anyhow::ensure!(
        task.json["id"] == "surface-suspended"
            && task.json["status"] == "suspended"
            && task.json["toolName"] == "scopedTool"
            && task.json["args"]["city"] == "Paris"
            && task.json["suspendPayload"]["prompt"] == "continue"
            && task.json["suspendedAt"] == "2026-03-02T11:00:00.000Z",
        "scoped task did not round trip: {}",
        task.text
    );
    expect(
        &stack
            .get(&stranger, "/api/background-tasks/surface-suspended")
            .await?,
        404,
        "other project task",
    )?;
    expect(
        &stack
            .get(&owner, "/api/background-tasks/never-existed")
            .await?,
        404,
        "missing scoped task",
    )?;

    let invalid = stack
        .post(
            &owner,
            "/api/background-tasks/surface-suspended/resume",
            &json!({}),
        )
        .await?;
    expect(&invalid, 400, "resume without resumeData")?;
    let stale = stack
        .post(
            &owner,
            "/api/background-tasks/surface-suspended/resume",
            &json!({"resumeData":{"answer":"Lyon"},"suspendedAt":"2026-03-02T10:00:00.000Z"}),
        )
        .await?;
    expect(&stale, 409, "stale resume token")?;
    let running = stack
        .post(
            &owner,
            "/api/background-tasks/surface-running/resume",
            &json!({"resumeData":{"answer":"Paris"}}),
        )
        .await?;
    expect(&running, 409, "resume a running task")?;

    let resumed = stack
        .post(
            &owner,
            "/api/background-tasks/surface-suspended/resume",
            &json!({"resumeData":{"answer":"Paris"},"suspendedAt":"2026-03-02T11:00:00.000Z"}),
        )
        .await?;
    expect(&resumed, 200, "resume suspended task")?;
    anyhow::ensure!(
        resumed.json["id"] == "surface-suspended"
            && resumed.json["status"] == "running"
            && resumed.json.get("suspendedAt").is_none()
            && resumed.json.get("suspendPayload").is_none(),
        "resume response did not change state: {}",
        resumed.text
    );

    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT resume_data FROM public.scarlett_background_tasks WHERE org_id = 'local' AND project_id = $1 AND id = $2",
    )
    .bind(project)
    .bind(scoped_id(project, "surface-suspended"))
    .fetch_one(stack.pool())
    .await?;
    anyhow::ensure!(
        stored == json!({"answer":"Paris"}),
        "resume data was not stored: {stored}"
    );

    let read_back = stack
        .get(&owner, "/api/background-tasks/surface-suspended")
        .await?;
    expect(&read_back, 200, "read resumed task")?;
    anyhow::ensure!(
        read_back.json["status"] == "running" && read_back.json.get("suspendedAt").is_none(),
        "resumed state did not persist: {}",
        read_back.text
    );
    let repeated = stack
        .post(
            &owner,
            "/api/background-tasks/surface-suspended/resume",
            &json!({"resumeData":{"answer":"Again"}}),
        )
        .await?;
    expect(&repeated, 409, "resume an already running task")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn background_task_project_stream_sends_snapshot_and_resume_event() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("surface-background-stream").await?;
    let caller = Caller::project(project);
    insert_scoped_task(&stack, project, "surface-suspended", "suspended").await?;

    let client = rig_reqwest::reqwest::Client::builder().no_proxy().build()?;
    let response = client
        .get(format!("{}/api/background-tasks/stream", stack.base()))
        .header("x-scarlett-project", project.to_string())
        .header("accept", "text/event-stream")
        .send()
        .await?;
    anyhow::ensure!(
        response.status() == 200,
        "scoped stream status: {}",
        response.status()
    );
    let mut stream = response.bytes_stream();
    let mut received = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !received.contains("background-task-suspended") {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "snapshot event missing: {received}"
        );
        let chunk = tokio::time::timeout_at(deadline, futures_util::StreamExt::next(&mut stream))
            .await?
            .ok_or_else(|| anyhow::anyhow!("stream ended: {received}"))??;
        received.push_str(&String::from_utf8_lossy(&chunk));
    }
    anyhow::ensure!(
        received.contains("surface-suspended") && received.contains("scopedTool"),
        "snapshot did not describe the stored task: {received}"
    );

    let resumed = stack
        .post(
            &caller,
            "/api/background-tasks/surface-suspended/resume",
            &json!({"resumeData":{"answer":"Paris"}}),
        )
        .await?;
    expect(&resumed, 200, "resume for stream")?;
    while !received.contains("background-task-resumed") {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "resume event missing: {received}"
        );
        let chunk = tokio::time::timeout_at(deadline, futures_util::StreamExt::next(&mut stream))
            .await?
            .ok_or_else(|| anyhow::anyhow!("stream ended: {received}"))??;
        received.push_str(&String::from_utf8_lossy(&chunk));
    }
    anyhow::ensure!(
        received.contains("surface-suspended") && received.contains("Paris"),
        "resume event did not carry task id and data: {received}"
    );
    Ok(())
}
