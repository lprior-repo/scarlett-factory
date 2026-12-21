use super::*;
use sqlx::Row;

#[tokio::test]
async fn controller_om_observes_only_each_sessions_owned_thread() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (session_id, thread_id, record_id, observations) in [
        (
            "mounted-om-session-a",
            "mounted-om-thread-a",
            Some("mounted-om-record-a"),
            Some("Observations for session A"),
        ),
        (
            "mounted-om-session-b",
            "mounted-om-thread-b",
            Some("mounted-om-record-b"),
            Some("Observations for session B"),
        ),
        (
            "mounted-om-session-empty",
            "mounted-om-thread-empty",
            None,
            None,
        ),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["threadId"], thread_id);
        if let (Some(record_id), Some(observations)) = (record_id, observations) {
            sqlx::query(
                r#"INSERT INTO scarlett_observational_memory
                   (id, "lookupKey", scope, "resourceId", "threadId", "activeObservations", "originType",
                    config, "generationCount", "pendingMessageTokens", "totalTokensObserved",
                    "observationTokenCount", "isObserving", "isReflecting", "isBufferingObservation",
                    "isBufferingReflection", "lastBufferedAtTokens", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'thread', 'local', $3, $4, 'initial', '{}', 1, 0, 11, 5,
                           false, false, false, false, 0, now(), now())"#,
            )
            .bind(record_id)
            .bind(format!("thread:{thread_id}"))
            .bind(thread_id)
            .bind(observations)
            .execute(&fx.pool)
            .await?;
        }
    }

    for (session_id, thread_id, record_id, observations) in [
        (
            "mounted-om-session-a",
            "mounted-om-thread-a",
            "mounted-om-record-a",
            "Observations for session A",
        ),
        (
            "mounted-om-session-b",
            "mounted-om-thread-b",
            "mounted-om-record-b",
            "Observations for session B",
        ),
    ] {
        let (status, response) = send(
            &router,
            Method::GET,
            &format!("/api/agent-controller/code/sessions/{session_id}/om"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["record"]["id"], record_id);
        assert_eq!(response["record"]["threadId"], thread_id);
        assert_eq!(response["record"]["resourceId"], "local");
        assert_eq!(response["record"]["activeObservations"], observations);
        assert_eq!(response["record"]["totalTokensObserved"], 11);
    }

    let (status, empty) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-om-session-empty/om",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty, json!({}));

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-om-missing-session/om",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing["error"],
        "No session \"mounted-om-missing-session\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    );

    let (status, unknown_controller) = send(
        &router,
        Method::GET,
        "/api/agent-controller/unknown/sessions/mounted-om-session-a/om",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown_controller}");
    assert_eq!(
        unknown_controller["error"],
        "agent controller \"unknown\" not found"
    );
    Ok(())
}

#[tokio::test]
async fn controller_notification_submission_validates_and_returns_scoped_errors() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let missing_session_path =
        "/api/agent-controller/code/sessions/mounted-notification-missing/notifications";

    let (status, missing_summary) = send(
        &router,
        Method::POST,
        missing_session_path,
        Some(json!({"source":"mounted-test","kind":"session-update"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing_summary}");
    assert_eq!(missing_summary["error"], "Invalid request body");
    assert_eq!(missing_summary["issues"][0]["field"], "summary");

    let (status, invalid_priority) = send(
        &router,
        Method::POST,
        missing_session_path,
        Some(json!({
            "source":"mounted-test",
            "kind":"session-update",
            "summary":"Invalid priority should be rejected",
            "priority":"critical"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_priority}");
    assert_eq!(invalid_priority["error"], "Invalid request body");
    assert_eq!(invalid_priority["issues"][0]["field"], "priority");

    let (status, valid_missing_session) = send(
        &router,
        Method::POST,
        missing_session_path,
        Some(json!({
            "source":"mounted-test",
            "kind":"session-update",
            "summary":"A valid notification for a missing session",
            "priority":"high"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{valid_missing_session}");
    assert_eq!(
        valid_missing_session["error"],
        "No session \"mounted-notification-missing\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    );

    let (status, unknown_controller) = send(
        &router,
        Method::POST,
        "/api/agent-controller/unknown/sessions/mounted-notification-missing/notifications",
        Some(
            json!({"source":"mounted-test","kind":"session-update","summary":"Unknown controller"}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown_controller}");
    assert_eq!(
        unknown_controller["error"],
        "agent controller \"unknown\" not found"
    );
    Ok(())
}

#[tokio::test]
async fn controller_notification_submission_persists_with_session_ownership() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (session_id, thread_id) in [
        (
            "mounted-notification-session",
            "mounted-notification-thread",
        ),
        (
            "mounted-notification-other-session",
            "mounted-notification-other-thread",
        ),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["threadId"], thread_id);
    }

    let (status, accepted) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions/mounted-notification-session/notifications",
        Some(json!({
            "source":"mounted-test",
            "kind":"session-update",
            "summary":"A notification for the owned session",
            "priority":"low",
            "sourceId":"mounted-notification-source",
            "dedupeKey":"mounted-notification-dedupe",
            "threadId":"mounted-notification-other-thread",
            "resourceId":"forged-resource",
            "payload":{"revision":3},
            "attributes":{"revision":3},
            "metadata":{"origin":"mounted-contract"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["accepted"], true);
    assert_eq!(accepted["decision"], "summarize");
    let notification_id = accepted["notificationId"]
        .as_str()
        .ok_or("accepted notification response omitted notificationId")?;
    let stored = sqlx::query(
        r#"SELECT id, "threadId", "resourceId", source, kind, summary, priority, "sourceId",
                  "dedupeKey", payload, attributes, metadata
           FROM scarlett_notifications WHERE id = $1"#,
    )
    .bind(notification_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        stored.try_get::<String, _>("threadId")?,
        "mounted-notification-thread"
    );
    assert_eq!(stored.try_get::<String, _>("resourceId")?, "local");
    assert_eq!(stored.try_get::<String, _>("source")?, "mounted-test");
    assert_eq!(stored.try_get::<String, _>("kind")?, "session-update");
    assert_eq!(
        stored.try_get::<String, _>("summary")?,
        "A notification for the owned session"
    );
    assert_eq!(stored.try_get::<String, _>("priority")?, "low");
    assert_eq!(
        stored.try_get::<Option<String>, _>("sourceId")?.as_deref(),
        Some("mounted-notification-source")
    );
    assert_eq!(
        stored.try_get::<Option<String>, _>("dedupeKey")?.as_deref(),
        Some("mounted-notification-dedupe")
    );
    assert_eq!(
        stored.try_get::<Option<Value>, _>("payload")?,
        Some(json!({"revision":3}))
    );
    assert_eq!(
        stored.try_get::<Option<Value>, _>("attributes")?,
        Some(json!({"revision":3}))
    );
    assert_eq!(
        stored.try_get::<Option<Value>, _>("metadata")?,
        Some(json!({"origin":"mounted-contract"}))
    );
    Ok(())
}
