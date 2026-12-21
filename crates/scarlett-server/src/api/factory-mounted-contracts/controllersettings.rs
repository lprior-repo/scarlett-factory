use super::*;

const SESSION_ID: &str = "mounted-controller-settings-session";
const THREAD_ID: &str = "mounted-controller-settings-thread";

#[tokio::test]
async fn controller_catalogs_and_workspace_report_the_mounted_controller() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, models) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/models",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{models}");
    assert_eq!(models, json!({"models":[]}));

    let (status, modes) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/modes",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{modes}");
    assert_eq!(modes, json!({"modes":[{"id":"build","name":"Build"}]}));

    let (status, workspace) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/workspace",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{workspace}");
    assert_eq!(workspace, json!({"hasWorkspace":true,"isReady":true}));

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/agent-controller/missing/modes",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing,
        json!({"error":"agent controller \"missing\" not found"})
    );
    Ok(())
}

#[tokio::test]
async fn session_mode_switch_reads_back_and_rejected_mode_preserves_state() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":SESSION_ID,"resourceId":"local","threadId":THREAD_ID})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["sessionId"], SESSION_ID);
    assert_eq!(created["threadId"], THREAD_ID);

    let (status, before) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["modeId"], "build");

    let (status, switched) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}/mode"),
        Some(json!({"modeId":"build"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(switched, json!({"ok":true}));

    let (status, after_switch) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_switch}");
    assert_eq!(after_switch["modeId"], "build");
    let persisted_after_switch: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD_ID)
    .bind("local")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted_after_switch["currentModeId"], "build");

    let (status, rejected) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}/mode"),
        Some(json!({"modeId":"plan"})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{rejected}");
    assert_eq!(rejected, json!({"error":"Mode not found: plan"}));

    let (status, after_rejection) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_rejection}");
    assert_eq!(after_rejection["modeId"], "build");
    let persisted_after_rejection: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD_ID)
    .bind("local")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted_after_rejection, persisted_after_switch);
    Ok(())
}
