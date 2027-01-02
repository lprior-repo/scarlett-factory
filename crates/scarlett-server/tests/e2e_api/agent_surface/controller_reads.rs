use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn controller_catalog_and_static_reads_are_available() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let catalog = stack.get(&local, "/api/agent-controller").await?;
    expect(&catalog, 200, "controller catalog")?;
    anyhow::ensure!(
        catalog.json["agentControllers"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["id"] == "code")),
        "code controller missing: {}",
        catalog.text
    );

    let modes = stack.get(&local, "/api/agent-controller/code/modes").await?;
    expect(&modes, 200, "controller modes")?;
    anyhow::ensure!(
        modes.json["modes"].as_array().is_some_and(|entries| {
            entries.iter().any(|entry| entry["id"] == "build")
                && entries.iter().any(|entry| entry["id"] == "plan")
        }),
        "build and plan modes missing: {}",
        modes.text
    );

    let models = stack.get(&local, "/api/agent-controller/code/models").await?;
    expect(&models, 200, "controller models")?;
    anyhow::ensure!(
        models.json["models"].is_array(),
        "models is not an array: {}",
        models.text
    );

    let runs = stack
        .get(&local, "/api/agent-controller/code/active-runs")
        .await?;
    expect(&runs, 200, "controller active runs")?;
    anyhow::ensure!(
        runs.json["runs"].is_array(),
        "runs is not an array: {}",
        runs.text
    );

    let workspace = stack
        .get(&local, "/api/agent-controller/code/workspace")
        .await?;
    expect(&workspace, 200, "controller workspace")?;
    anyhow::ensure!(
        workspace.json["hasWorkspace"] == false,
        "unexpected workspace: {}",
        workspace.text
    );

    let missing = stack
        .get(&local, "/api/agent-controller/unknown-controller/modes")
        .await?;
    expect(&missing, 404, "unknown controller modes")?;

    let anonymous = stack
        .get(&Caller::Anonymous, "/api/agent-controller")
        .await?;
    expect(&anonymous, 401, "anonymous controller catalog")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn controller_session_reads_reflect_the_created_thread() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let missing = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/never-created",
        )
        .await?;
    expect(&missing, 404, "session overview for missing session")?;

    let created = stack
        .post(
            &local,
            "/api/agent-controller/code/sessions",
            &json!({
                "sessionId":"surface-session",
                "resourceId":"local",
                "threadId":"surface-thread"
            }),
        )
        .await?;
    expect(&created, 200, "create controller session")?;
    anyhow::ensure!(
        created.json == json!({
            "controllerId":"code",
            "sessionId":"surface-session",
            "resourceId":"local",
            "threadId":"surface-thread"
        }),
        "created session returned wrong identity: {}",
        created.text
    );

    let overview = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session",
        )
        .await?;
    expect(&overview, 200, "session overview")?;
    anyhow::ensure!(
        overview.json["controllerId"] == "code"
            && overview.json["sessionId"] == "surface-session"
            && overview.json["threadId"] == "surface-thread"
            && overview.json["resourceId"] == "local"
            && overview.json["running"].is_boolean()
            && overview.json["tasks"].is_array(),
        "overview identity mismatch: {}",
        overview.text
    );

    let omitted = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session?sessionScope=global",
        )
        .await?;
    expect(&omitted, 400, "removed sessionScope query")?;
    anyhow::ensure!(
        omitted.json["error"] == "Invalid query parameters",
        "unexpected sessionScope rejection: {}",
        omitted.text
    );

    let foreign = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session?threadId=never-bound",
        )
        .await?;
    expect(&foreign, 404, "overview for unknown thread")?;

    let om = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session/om",
        )
        .await?;
    expect(&om, 200, "OM record")?;
    anyhow::ensure!(
        om.json.is_object() && !om.json.is_null(),
        "OM record is not an object: {}",
        om.text
    );

    let resources = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session/resources",
        )
        .await?;
    expect(&resources, 200, "session resource ids")?;
    anyhow::ensure!(
        resources.json["resourceIds"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry == "local")),
        "local resource id missing: {}",
        resources.text
    );

    let permissions = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session/permissions",
        )
        .await?;
    expect(&permissions, 200, "session permissions")?;
    anyhow::ensure!(
        permissions.json["grants"].is_object()
            && permissions.json["grants"]["categories"].is_array()
            && permissions.json["grants"]["tools"].is_array(),
        "permissions grants missing: {}",
        permissions.text
    );

    let threads = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session/threads",
        )
        .await?;
    expect(&threads, 200, "session threads")?;
    anyhow::ensure!(
        threads.json["threads"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["id"] == "surface-thread")),
        "created thread missing from list: {}",
        threads.text
    );

    let messages = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-session/threads/surface-thread/messages",
        )
        .await?;
    expect(&messages, 200, "session thread messages")?;
    anyhow::ensure!(
        messages.json["messages"].is_array(),
        "messages is not an array: {}",
        messages.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn controller_goal_permissions_and_thread_mutations_round_trip() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let created = stack
        .post(
            &local,
            "/api/agent-controller/code/sessions",
            &json!({
                "sessionId":"surface-goal-session",
                "resourceId":"local",
                "threadId":"surface-goal-thread"
            }),
        )
        .await?;
    expect(&created, 200, "create goal session")?;

    let empty = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/goal",
        )
        .await?;
    expect(&empty, 200, "empty controller goal")?;
    anyhow::ensure!(
        empty.json == json!({}),
        "unexpected initial goal: {}",
        empty.text
    );

    let set = stack
        .post(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/goal",
            &json!({"objective":"Surface controller goal","maxRuns":4}),
        )
        .await?;
    expect(&set, 200, "set controller goal")?;
    anyhow::ensure!(
        set.json["goal"]["objective"] == "Surface controller goal"
            && set.json["goal"]["maxRuns"] == 4,
        "goal was not saved: {}",
        set.text
    );

    let updated = stack
        .put(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/goal",
            &json!({"maxRuns":3}),
        )
        .await?;
    expect(&updated, 200, "update controller goal")?;
    anyhow::ensure!(
        updated.json["goal"]["objective"] == "Surface controller goal"
            && updated.json["goal"]["maxRuns"] == 3,
        "goal update was not applied: {}",
        updated.text
    );

    let read = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/goal",
        )
        .await?;
    expect(&read, 200, "read controller goal")?;
    anyhow::ensure!(
        read.json["goal"]["objective"] == "Surface controller goal"
            && read.json["goal"]["maxRuns"] == 3,
        "goal readback differs: {}",
        read.text
    );

    let cleared = stack
        .delete(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/goal",
        )
        .await?;
    expect(&cleared, 200, "clear controller goal")?;
    anyhow::ensure!(
        cleared.json == json!({"ok":true}),
        "clear did not acknowledge: {}",
        cleared.text
    );
    let after = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/goal",
        )
        .await?;
    expect(&after, 200, "goal after clear")?;
    anyhow::ensure!(
        after.json == json!({}),
        "goal survived clear: {}",
        after.text
    );

    let revoked = stack
        .delete(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/permissions/grants/categories/execute",
        )
        .await?;
    expect(&revoked, 200, "revoke category grant")?;
    anyhow::ensure!(
        revoked.json["ok"] == true,
        "revoke did not acknowledge: {}",
        revoked.text
    );

    let deleted = stack
        .delete(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/threads/surface-goal-thread",
        )
        .await?;
    expect(&deleted, 200, "delete controller thread")?;
    anyhow::ensure!(
        deleted.json["ok"] == true,
        "delete did not acknowledge: {}",
        deleted.text
    );

    let missing = stack
        .delete(
            &local,
            "/api/agent-controller/code/sessions/surface-goal-session/threads/surface-goal-thread",
        )
        .await?;
    expect(&missing, 404, "delete missing controller thread")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn controller_stream_reports_unstarted_sessions() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let missing = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/never-streamed/stream",
        )
        .await?;
    expect(&missing, 404, "stream for missing session")?;

    let created = stack
        .post(
            &local,
            "/api/agent-controller/code/sessions",
            &json!({
                "sessionId":"surface-stream-session",
                "resourceId":"local",
                "threadId":"surface-stream-thread"
            }),
        )
        .await?;
    expect(&created, 200, "create stream session")?;

    let opened = stack
        .get(
            &local,
            "/api/agent-controller/code/sessions/surface-stream-session/stream",
        )
        .await?;
    expect(&opened, 404, "stream for session without a stored thread")?;
    anyhow::ensure!(
        opened.json["error"] == "Session not found",
        "unexpected stream body: {}",
        opened.text
    );
    Ok(())
}
