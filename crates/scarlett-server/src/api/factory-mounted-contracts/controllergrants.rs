use super::*;
use scarlett_runtime::turn::approval_park::ParkingApprovalGate;
use scarlett_runtime::turn::controller_turn::{ApprovalDecision, AsyncApprovalGate};
use std::sync::Arc;

const GRANT_SESSION: &str = "mounted-controller-grants-session";
const GRANT_THREAD: &str = "mounted-controller-grants-thread";
const LIVE_GRANT_SESSION: &str = "mounted-controller-live-grant-session";
const LIVE_GRANT_THREAD: &str = "mounted-controller-live-grant-thread";

struct CloseHub(Arc<scarlett_runtime::turn::approval_park::ApprovalHub>);
impl Drop for CloseHub {
    fn drop(&mut self) {
        let _ = self.0.close();
    }
}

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
async fn controller_category_grant_fixture_read_and_revoke_from_the_current_thread() -> TestResult {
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
async fn controller_always_allow_approval_feed_permissions_grants() -> TestResult {
    let fx = fixture().await?;
    let mut storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    let (_shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown_rx);
    let registry = Arc::clone(&runtime.registry);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    create_session(&router, LIVE_GRANT_SESSION, LIVE_GRANT_THREAD).await?;
    let hub = registry
        .live_gate(LIVE_GRANT_SESSION)
        .await
        .ok_or("missing live controller approval registry")?;
    let _close = CloseHub(Arc::clone(&hub));
    let waiting_hub = Arc::clone(&hub);
    let waiting_thread = LIVE_GRANT_THREAD.to_owned();
    let call = tokio::spawn(async move {
        let mut gate = ParkingApprovalGate::new(waiting_hub, &waiting_thread, "grant-run");
        gate.decide("grant-call", "factory_apply_patch", &json!({}))
            .await
    });
    let parked_hub = Arc::clone(&hub);
    let parked = tokio::task::spawn_blocking(move || {
        parked_hub.wait_for_parked_within(1, Duration::from_secs(3))
    })
    .await??;
    assert_eq!(
        parked,
        scarlett_runtime::turn::approval_park::ParkWait::Parked
    );

    let session = format!("/api/agent-controller/code/sessions/{LIVE_GRANT_SESSION}");
    let (status, approved) = send(
        &router,
        Method::POST,
        &format!("{session}/tool-approval"),
        Some(json!({
            "toolCallId":"grant-call",
            "approved":true,
            "alwaysAllowCategory":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved, json!({"ok":true}));
    assert_eq!(
        timeout(Duration::from_secs(2), call).await???,
        ApprovalDecision::Approved
    );

    let (status, permissions) = send(
        &router,
        Method::GET,
        &format!("{session}/permissions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{permissions}");
    assert_eq!(permissions["grants"]["categories"], json!(["edit"]));
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT category FROM controller_thread_category_grants WHERE thread_id = $1 AND tool_name = 'factory_apply_patch'",
    )
    .bind(LIVE_GRANT_THREAD)
    .fetch_optional(&fx.pool)
    .await?;
    assert_eq!(stored.as_deref(), Some("edit"));
    Ok(())
}
