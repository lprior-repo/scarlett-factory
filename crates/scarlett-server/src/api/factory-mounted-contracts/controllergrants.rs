use super::*;

const GRANT_SESSION: &str = "mounted-controller-grants-session";
const GRANT_THREAD: &str = "mounted-controller-grants-thread";
const PLAN_SESSION: &str = "mounted-controller-plan-session";
const PLAN_THREAD: &str = "mounted-controller-plan-thread";

async fn create_session(router: &Router, session: &str, thread: &str) -> TestResult<Value> {
    let (status, created) = send(
        router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session,"resourceId":"local","threadId":thread})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(created)
}

#[tokio::test]
async fn controller_category_grants_read_and_revoke_from_the_current_thread() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    create_session(&router, GRANT_SESSION, GRANT_THREAD).await?;
    let session = format!("/api/agent-controller/code/sessions/{GRANT_SESSION}");

    let (status, fresh) = send(
        &router,
        Method::GET,
        &format!("{session}/permissions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert_eq!(fresh["grants"], json!({"categories":[],"tools":[]}));

    sqlx::query(
        r#"INSERT INTO controller_thread_category_grants (thread_id, resource_id, category, tool_name)
        VALUES ($1, 'local', 'edit', 'factory_apply_patch')"#,
    )
    .bind(GRANT_THREAD)
    .execute(&fx.pool)
    .await?;

    let (status, granted) = send(
        &router,
        Method::GET,
        &format!("{session}/permissions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{granted}");
    assert_eq!(granted["grants"]["categories"], json!(["edit"]));
    assert_eq!(granted["grants"]["tools"], json!([]));

    let (status, revoked) = send(
        &router,
        Method::DELETE,
        &format!("{session}/permissions/grants/categories/edit"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{revoked}");
    assert_eq!(revoked, json!({"ok":true,"revoked":true}));
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM controller_thread_category_grants WHERE thread_id = $1",
    )
    .bind(GRANT_THREAD)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining, 0);

    let (status, revoked_again) = send(
        &router,
        Method::DELETE,
        &format!("{session}/permissions/grants/categories/edit"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{revoked_again}");
    assert_eq!(revoked_again, json!({"ok":true,"revoked":false}));

    let (status, after) = send(
        &router,
        Method::GET,
        &format!("{session}/permissions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["grants"], json!({"categories":[],"tools":[]}));

    let (status, invalid) = send(
        &router,
        Method::DELETE,
        &format!("{session}/permissions/grants/categories/bogus"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(
        invalid,
        json!({"error":"Invalid path parameters","issues":[{"field":"category","message":"Invalid option: expected one of \"read\"|\"edit\"|\"execute\"|\"mcp\"|\"other\""}]})
    );
    Ok(())
}

#[tokio::test]
async fn controller_plan_mode_switches_and_rejection_preserves_the_mode() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    create_session(&router, PLAN_SESSION, PLAN_THREAD).await?;
    let session = format!("/api/agent-controller/code/sessions/{PLAN_SESSION}");

    let (status, switched) = send(
        &router,
        Method::POST,
        &format!("{session}/mode"),
        Some(json!({"modeId":"plan"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(switched, json!({"ok":true}));

    let (status, overview) = send(&router, Method::GET, &session, None).await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["modeId"], "plan");
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = $1")
        .bind(PLAN_THREAD)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(metadata["currentModeId"], "plan");

    let (status, rejected) = send(
        &router,
        Method::POST,
        &format!("{session}/mode"),
        Some(json!({"modeId":"not-real"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected, json!({"error":"Mode not found: not-real"}));

    let (status, after) = send(&router, Method::GET, &session, None).await?;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["modeId"], "plan");
    let metadata_after: Value =
        sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = $1")
            .bind(PLAN_THREAD)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(metadata_after, metadata);
    Ok(())
}
