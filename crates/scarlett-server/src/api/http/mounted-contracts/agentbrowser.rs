use super::*;
use crate::units::browser::Runtime;

#[tokio::test]
async fn browser_session_reports_configured_screencast_without_active_session() -> TestResult {
    let fx = fixture().await?;
    let runtime = Runtime::configured(&json!({"enabled":true,"headless":true}))
        .ok_or("enabled browser runtime was not configured")?;
    let router = router_for(&fx).await?.layer(axum::Extension(runtime));

    let (status, session) = send(
        &router,
        Method::GET,
        "/api/agents/code-agent/browser/session?threadId=mounted-thread",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(
        session,
        json!({"hasSession":false,"screencastAvailable":true})
    );
    Ok(())
}

#[tokio::test]
async fn browser_session_is_absent_for_known_and_missing_agents() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for agent_id in ["code-agent", "no-such-agent"] {
        let path = format!("/api/agents/{agent_id}/browser/session?threadId=mounted-thread");
        let (status, session) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{agent_id}: {session}");
        assert_eq!(
            session,
            json!({"hasSession":false,"screencastAvailable":false})
        );
    }
    Ok(())
}

#[tokio::test]
async fn unsupported_browser_routes_reject_agents_even_when_runtime_is_enabled() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?.layer(axum::Extension(
        Runtime::configured(&json!({"enabled":true,"headless":true}))
            .ok_or("enabled browser runtime was not configured")?,
    ));

    for (method, path) in [
        (
            Method::POST,
            "/api/agents/no-such-agent/browser/stream-ticket",
        ),
        (
            Method::GET,
            "/browser/no-such-agent/stream?threadId=mounted-thread",
        ),
    ] {
        let body = (method == Method::POST).then(|| json!({"threadId":"mounted-thread"}));
        let (status, _, body) = raw_project(&router, method, path, Some(V1_PROJECT), body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body:?}");
        assert!(
            String::from_utf8_lossy(&body).contains("No browser session for this agent"),
            "{path}: {body:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn close_and_ticket_routes_are_not_fabricated_without_browser_stream_service() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for agent_id in ["code-agent", "no-such-agent"] {
        for action in ["close", "stream-ticket"] {
            let path = format!("/api/agents/{agent_id}/browser/{action}");
            let (status, _, body) = raw(
                &router,
                Method::POST,
                &path,
                Some(json!({"threadId":"mounted-thread"})),
            )
            .await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body:?}");
            assert_eq!(body, "404 Not Found", "{path}");
        }
    }
    Ok(())
}
