use super::*;
use sqlx::PgPool;
async fn call(router: &Router, path: &str, data: Value) -> TestResult<(StatusCode, Value)> {
    if !path.starts_with("/api/agents/") {
        return send(router, Method::POST, path, Some(json!({"data":data}))).await;
    }
    let id = uuid::Uuid::new_v4().to_string();
    let payload = json!({"data":data,"toolCallId":id});
    let (status, pending) = send(router, Method::POST, path, Some(payload.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
    assert_eq!(pending["status"], "requires-approval");
    assert_eq!(pending["toolCallId"], id);
    let (status, approved) = send(
        router,
        Method::POST,
        "/api/agents/code-agent/approve-tool-call",
        Some(json!({"runId":pending["runId"],"toolCallId":id})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["accepted"], true);
    send(router, Method::POST, path, Some(payload)).await
}
async fn seed_thread(pool: &PgPool, thread_id: &str, resource_id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ")
           VALUES ($1,$2,'mounted inbox thread','{}'::jsonb,now(),now(),now(),now())"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_notification(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    notification_id: &str,
    status: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_notifications
           (id,"threadId","resourceId","agentId",source,kind,priority,status,summary,
            "coalescedCount","deliveryAttempts","createdAt","updatedAt","createdAtZ","updatedAtZ")
           VALUES ($1,$2,$3,'code-agent','mounted','build-result','medium',$4,$5,1,0,now(),now(),now(),now())"#,
    )
    .bind(notification_id)
    .bind(thread_id)
    .bind(resource_id)
    .bind(status)
    .bind(format!("Notification {notification_id}"))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn global_and_agent_inboxes_preserve_the_sdk_missing_thread_error() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for path in [
        "/api/tools/notification-inbox/execute",
        "/api/agents/code-agent/tools/notification-inbox/execute",
    ] {
        let (status, body) = call(&router, path, json!({"action":"list"})).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"], "notification-inbox requires a threadId");
    }
    Ok(())
}

#[tokio::test]
async fn global_and_agent_inboxes_list_owned_records_and_mark_them_seen() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let pool = fx.pool;
    let suffix = uuid::Uuid::new_v4();
    let thread_id = format!("mounted-inbox-thread-{suffix}");
    let notification_id = format!("mounted-inbox-notification-{suffix}");
    let agent_notification_id = format!("mounted-inbox-agent-notification-{suffix}");
    let foreign_thread_id = format!("mounted-inbox-foreign-thread-{suffix}");
    let foreign_notification_id = format!("mounted-inbox-foreign-notification-{suffix}");
    seed_thread(&pool, &thread_id, "local").await?;
    seed_thread(&pool, &foreign_thread_id, "foreign-resource").await?;
    seed_notification(&pool, &thread_id, "local", &notification_id, "pending").await?;
    seed_notification(
        &pool,
        &thread_id,
        "local",
        &agent_notification_id,
        "pending",
    )
    .await?;
    seed_notification(
        &pool,
        &foreign_thread_id,
        "foreign-resource",
        &foreign_notification_id,
        "pending",
    )
    .await?;

    let (status, listed) = call(
        &router,
        "/api/tools/notification-inbox/execute",
        json!({"action":"list","threadId":thread_id,"resourceId":"forged-resource"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["notifications"].as_array().map(Vec::len), Some(2));
    assert!(
        listed["notifications"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == notification_id))
    );
    assert_eq!(listed["notifications"][0]["status"], "seen");
    assert_eq!(listed["markedSeen"], 2);
    let stored_status: String = sqlx::query_scalar(
        r#"SELECT status FROM scarlett_notifications WHERE "threadId"=$1 AND id=$2"#,
    )
    .bind(&thread_id)
    .bind(&notification_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_status, "seen");

    let (status, agent_listed) = call(
        &router,
        "/api/agents/code-agent/tools/notification-inbox/execute",
        json!({"action":"list","threadId":thread_id}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{agent_listed}");
    assert_eq!(
        agent_listed["notifications"].as_array().map(Vec::len),
        Some(0)
    );

    for thread in ["unowned-inbox-thread", foreign_thread_id.as_str()] {
        let (status, denied) = call(
            &router,
            "/api/tools/notification-inbox/execute",
            json!({"action":"list","threadId":thread,"resourceId":"local"}),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(denied["error"], "Thread not found");
    }
    Ok(())
}

#[tokio::test]
async fn agent_inbox_read_delivers_once_and_updates_status() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let pool = fx.pool;
    let thread_id = format!("mounted-inbox-read-thread-{}", uuid::Uuid::new_v4());
    let notification_id = format!("mounted-inbox-read-notification-{}", uuid::Uuid::new_v4());
    seed_thread(&pool, &thread_id, "local").await?;
    seed_notification(&pool, &thread_id, "local", &notification_id, "pending").await?;

    let (status, first_read) = call(
        &router,
        "/api/agents/code-agent/tools/notification-inbox/execute",
        json!({"action":"read","threadId":thread_id,"id":notification_id}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first_read}");
    assert_eq!(first_read["delivered"], 1);
    assert_eq!(
        first_read["message"],
        "1 notification will now be delivered."
    );

    let (status, second_read) = call(
        &router,
        "/api/agents/code-agent/tools/notification-inbox/execute",
        json!({"action":"read","threadId":thread_id,"id":notification_id}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_read}");
    assert_eq!(second_read["delivered"], 0);
    assert_eq!(second_read["alreadyRead"], 1);

    let row = sqlx::query(
        r#"SELECT status,"deliveredSignalId" FROM scarlett_notifications WHERE "threadId"=$1 AND id=$2"#,
    )
    .bind(&thread_id)
    .bind(&notification_id)
    .fetch_one(&pool)
    .await?;
    use sqlx::Row;
    assert_eq!(row.try_get::<String, _>("status")?, "seen");
    let signal_id = row.try_get::<Option<String>, _>("deliveredSignalId")?;
    assert!(signal_id.is_some());
    let signal_count: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM scarlett_messages WHERE thread_id=$1 AND "resourceId"='local' AND id=$2 AND role='signal' AND type='notification'"#,
    )
    .bind(&thread_id)
    .bind(signal_id.as_deref())
    .fetch_one(&pool)
    .await?;
    assert_eq!(signal_count, 1);
    Ok(())
}

#[tokio::test]
async fn global_inbox_searches_and_changes_notification_status() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let pool = fx.pool;
    let thread_id = format!("mounted-inbox-actions-thread-{}", uuid::Uuid::new_v4());
    let notification_id = format!(
        "mounted-inbox-actions-notification-{}",
        uuid::Uuid::new_v4()
    );
    seed_thread(&pool, &thread_id, "local").await?;
    seed_notification(&pool, &thread_id, "local", &notification_id, "pending").await?;

    let (status, searched) = call(
        &router,
        "/api/tools/notification-inbox/execute",
        json!({"action":"search","threadId":thread_id,"query":"Notification"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{searched}");
    assert_eq!(searched["notifications"][0]["id"], notification_id);
    assert_eq!(searched["markedSeen"], 1);

    let (status, archived) = call(
        &router,
        "/api/tools/notification-inbox/execute",
        json!({"action":"archive","threadId":thread_id,"id":notification_id}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{archived}");
    assert_eq!(archived["notification"]["status"], "archived");
    Ok(())
}

#[tokio::test]
async fn bulk_read_skips_unavailable_and_lists_failed_once() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let pool = &fx.pool;
    let path = "/api/tools/notification-inbox/execute";
    let thread = "bulk-read";
    seed_thread(pool, thread, "local").await?;
    for (id, status) in [
        ("failed", "failed"),
        ("ready", "pending"),
        ("missing", "pending"),
        ("prior", "delivered"),
    ] {
        seed_notification(pool, thread, "local", id, status).await?;
    }
    sqlx::query(r#"UPDATE scarlett_notifications SET "agentId"=NULL WHERE id='missing'"#)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"UPDATE scarlett_notifications SET "deliveredSignalId"='already' WHERE id='prior'"#,
    )
    .execute(pool)
    .await?;
    let (status, body) = call(&router, path, json!({"threadId":thread,"action":"read"})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["delivered"], 1);
    assert_eq!(body["markedSeen"], 1);
    assert_eq!(body["unavailable"], 1);
    sqlx::query(r#"UPDATE scarlett_notifications SET payload='{"debug":1}'::jsonb,metadata='{"hidden":true}'::jsonb WHERE id='failed'"#).execute(pool).await?;
    let (_, page) = call(
        &router,
        path,
        json!({"threadId":thread,"action":"list","status":"failed"}),
    )
    .await?;
    assert_eq!(page["notifications"][0]["status"], "failed", "{page}");
    assert_eq!(page["markedSeen"], 1);
    for key in ["metadata", "payload"] {
        assert!(page["notifications"][0].get(key).is_none());
    }
    let (_, rest) = call(&router, path, json!({"threadId":thread,"action":"list"})).await?;
    assert_eq!(rest["notifications"].as_array().map(Vec::len), Some(1));
    assert_eq!(rest["notifications"][0]["id"], "missing");
    for (action, expected) in [("markSeen", "seen"), ("dismiss", "dismissed")] {
        let (_, response) = call(
            &router,
            path,
            json!({"threadId":thread,"id":"missing","action":action}),
        )
        .await?;
        assert_eq!(response["notification"]["status"], expected, "{response}");
    }
    Ok(())
}
