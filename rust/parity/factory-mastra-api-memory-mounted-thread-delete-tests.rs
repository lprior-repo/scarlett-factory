use super::{
    Blocker, fixture, insert_message_on, join_bounded, message_row, request, seed_message,
    seed_thread, wait_blocked,
};
use axum::{
    body::Body,
    http::{Method, StatusCode},
};
use serde_json::json;
use std::error::Error;

const RAW_THREAD: &str = "delete-race-raw";
const CONTROLLER_THREAD: &str = "delete-race-controller";
const CONTROLLER_SESSION: &str = "delete-race-session";
const MSG: &str = "delete-race-message";
const CONTENT: &str = r#"{"format":2,"parts":[{"type":"text","text":"committed"}]}"#;
const AT: &str = "2025-03-11T00:00:00.000Z";
const CONTROLLER_PATH: &str =
    "/api/agent-controller/code/sessions/delete-race-session/threads/delete-race-controller";

#[tokio::test]
async fn sweep_sees_messages_committed_by_parent_lock_holder()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, CONTROLLER_SESSION, "local").await?;
    for (thread, path, expected) in [
        (
            RAW_THREAD,
            "/api/memory/threads/delete-race-raw?agentId=code-agent",
            json!({"result":"Thread deleted"}),
        ),
        (
            RAW_THREAD,
            "/api/memory/network/threads/delete-race-raw?agentId=code-agent",
            json!({"result":"Thread deleted"}),
        ),
        (CONTROLLER_THREAD, CONTROLLER_PATH, json!({"ok":true})),
    ] {
        seed_thread(&fx.pool, thread, "local").await?;
        let mut blocker = Blocker::new(&fx.blocker).await?;
        blocker.lock_thread(thread).await?;
        insert_message_on(&mut blocker.tx, MSG, thread, "local", "user", CONTENT, AT).await?;
        let task = request(&fx.router, Method::DELETE, path, Body::empty());
        wait_blocked(&fx.observer, "%DELETE FROM mastra_threads%", blocker.pid).await?;
        blocker.tx.commit().await?;
        assert_eq!(join_bounded(task).await?, (StatusCode::OK, expected));
        assert!(
            message_row(&fx.pool, MSG).await?.is_none(),
            "delete missed a committed child: {path}"
        );
        let parent: Option<String> =
            sqlx::query_scalar("SELECT id FROM mastra_threads WHERE id=$1")
                .bind(thread)
                .fetch_optional(&fx.pool)
                .await?;
        assert_eq!(parent, None, "parent must be deleted: {path}");
    }
    Ok(())
}

#[tokio::test]
async fn controller_delete_rechecks_scope_before_cleanup()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, CONTROLLER_SESSION, "local").await?;
    seed_thread(&fx.pool, CONTROLLER_THREAD, "local").await?;
    seed_message(
        &fx.pool,
        MSG,
        CONTROLLER_THREAD,
        "local",
        "user",
        CONTENT,
        AT,
    )
    .await?;
    let prior = message_row(&fx.pool, MSG)
        .await?
        .ok_or("missing committed child")?;
    let mut blocker = Blocker::new(&fx.blocker).await?;
    blocker.lock_thread(CONTROLLER_THREAD).await?;
    let task = request(&fx.router, Method::DELETE, CONTROLLER_PATH, Body::empty());
    wait_blocked(&fx.observer, "%DELETE FROM mastra_threads%", blocker.pid).await?;
    sqlx::query(r#"UPDATE mastra_threads SET "resourceId"='changed' WHERE id=$1"#)
        .bind(CONTROLLER_THREAD)
        .execute(&mut *blocker.tx)
        .await?;
    blocker.tx.commit().await?;
    assert_eq!(
        join_bounded(task).await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Thread not found: delete-race-controller"})
        )
    );
    assert_eq!(message_row(&fx.pool, MSG).await?, Some(prior));
    let resource: String =
        sqlx::query_scalar(r#"SELECT "resourceId" FROM mastra_threads WHERE id=$1"#)
            .bind(CONTROLLER_THREAD)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(resource, "changed");
    Ok(())
}

#[tokio::test]
async fn missing_raw_parent_still_sweeps_its_orphan() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_message(&fx.pool, MSG, RAW_THREAD, "local", "user", CONTENT, AT).await?;
    let (status, body) = join_bounded(request(
        &fx.router,
        Method::DELETE,
        "/api/memory/threads/delete-race-raw?agentId=code-agent",
        Body::empty(),
    ))
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::NOT_FOUND, json!({"error":"Thread not found"}))
    );
    assert!(message_row(&fx.pool, MSG).await?.is_none());
    Ok(())
}
