use super::*;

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
