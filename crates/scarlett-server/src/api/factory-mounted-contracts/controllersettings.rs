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
    assert_eq!(
        modes,
        json!({"modes":[{"id":"build","name":"Build"},{"id":"plan","name":"Plan"}]})
    );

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
async fn a_thread_without_metadata_accepts_a_mode_and_an_owner() -> TestResult {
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

    for (path, body, key, saved) in [
        (
            "mode".to_owned(),
            json!({"modeId":"build"}),
            "currentModeId",
            "build",
        ),
        (
            format!("threads/{THREAD_ID}/owner"),
            json!({}),
            "ownerId",
            "local",
        ),
    ] {
        sqlx::query("UPDATE scarlett_threads SET metadata = NULL WHERE id = $1")
            .bind(THREAD_ID)
            .execute(&fx.pool)
            .await?;
        let (status, reply) = send(
            &router,
            Method::POST,
            &format!("/api/agent-controller/code/sessions/{SESSION_ID}/{path}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{path}: {reply}");
        let metadata: Value =
            sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = $1")
                .bind(THREAD_ID)
                .fetch_one(&fx.pool)
                .await?;
        assert_eq!(metadata[key], saved, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn the_overview_reports_the_requested_threads_settings() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session = format!("/api/agent-controller/code/sessions/{SESSION_ID}");
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":SESSION_ID,"resourceId":"local","threadId":THREAD_ID})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("{session}/threads/clone"),
        Some(json!({"sourceThreadId":THREAD_ID})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    let clone = cloned["id"].as_str().ok_or("clone response omitted id")?;

    for (thread, threshold, level) in [(THREAD_ID, 11_111, "low"), (clone, 22_222, "high")] {
        sqlx::query(
            "UPDATE scarlett_threads SET metadata = COALESCE(metadata, '{}'::jsonb) || $2 WHERE id = $1",
        )
        .bind(thread)
        .bind(json!({"observationThreshold":threshold,"thinkingLevel":level}))
        .execute(&fx.pool)
        .await?;
    }
    for (thread, threshold, level) in [(THREAD_ID, 11_111, "low"), (clone, 22_222, "high")] {
        let (status, overview) = send(
            &router,
            Method::GET,
            &format!("{session}?threadId={thread}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{overview}");
        assert_eq!(overview["threadId"], thread);
        assert_eq!(overview["omProgress"]["threshold"], threshold);
        assert_eq!(overview["settings"]["thinkingLevel"], level);
    }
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
        Some(json!({"modeId":"not-real"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected, json!({"error":"Mode not found: not-real"}));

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
