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

use scarlett_runtime::pg::agent_turn_admission::{
    AdmissionReceipt, AdmissionRequest, AdmissionState, ClaimOutcome, Settlement, admit_turn,
    begin_effect, claim_next_turn, ensure_admission_schema, read_admission, settle_admission_turn,
    thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;

const RAW_THREAD: &str = "delete-race-raw";
const CONTROLLER_THREAD: &str = "delete-race-controller";
const CONTROLLER_SESSION: &str = "delete-race-session";
const MSG: &str = "delete-race-message";
const CONTENT: &str =
    r#"{"format":2,"content":"committed","parts":[{"type":"text","text":"committed"}]}"#;
const AT: &str = "2025-03-11T00:00:00.000Z";
const CONTROLLER_PATH: &str =
    "/api/agent-controller/code/sessions/delete-race-session/threads/delete-race-controller";

#[tokio::test]
async fn live_admission_delete_is_rejected_without_losing_thread_or_messages()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    ensure_admission_schema(&fx.pool).await?;
    seed_thread(&fx.pool, RAW_THREAD, "local").await?;
    seed_message(&fx.pool, MSG, RAW_THREAD, "local", "user", CONTENT, AT).await?;
    let prior_message = message_row(&fx.pool, MSG)
        .await?
        .ok_or_else(|| std::io::Error::other("missing seeded message"))?;

    let receipt = admit_turn(
        &fx.pool,
        &AdmissionRequest {
            thread_id: RAW_THREAD,
            resource_id: "local",
            payload: json!({"prompt":"keep this thread until the turn settles"}),
            retry_key: None,
        },
    )
    .await?;
    let AdmissionReceipt::Admitted(admitted) = receipt else {
        return Err(
            std::io::Error::other(format!("expected a fresh admission, got {receipt:?}")).into(),
        );
    };
    let claimed = claim_next_turn(&fx.pool, "local", RAW_THREAD, "delete-owner", 600_000).await?;
    let ClaimOutcome::Claimed(claimed, _) = claimed else {
        return Err(std::io::Error::other(format!(
            "expected a claimed admission, got {claimed:?}"
        ))
        .into());
    };
    let permission = begin_effect(
        &fx.pool,
        "local",
        RAW_THREAD,
        &admitted.admission_id,
        claimed.generation,
        "delete-owner",
        600_000,
    )
    .await?;

    let (status, body) = join_bounded(request(
        &fx.router,
        Method::DELETE,
        "/api/memory/threads/delete-race-raw?agentId=code-agent",
        Body::empty(),
    ))
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"})
        ),
        "native delete must surface the active-admission guard as a storage failure"
    );
    let parent: Option<String> = sqlx::query_scalar("SELECT id FROM scarlett_threads WHERE id=$1")
        .bind(RAW_THREAD)
        .fetch_optional(&fx.pool)
        .await?;
    assert_eq!(parent.as_deref(), Some(RAW_THREAD));
    assert_eq!(message_row(&fx.pool, MSG).await?, Some(prior_message));
    let still_live = read_admission(&fx.pool, "local", RAW_THREAD, &admitted.admission_id)
        .await?
        .ok_or_else(|| std::io::Error::other("delete removed the active admission"))?;
    assert_eq!(still_live.state, AdmissionState::EffectStarted);

    let settled = settle_admission_turn(
        &fx.pool,
        "local",
        RAW_THREAD,
        &permission,
        &Settlement::Completed {
            detail: json!({"status":"ok"}),
            user: NewMessage {
                id: "delete-live-admission-user",
                thread_id: RAW_THREAD,
                resource_id: "local",
                role: "user",
                content: CONTENT,
                created_at: Some("2025-03-11T00:00:00.001Z"),
            },
            assistant: NewMessage {
                id: "delete-live-admission-assistant",
                thread_id: RAW_THREAD,
                resource_id: "local",
                role: "assistant",
                content: CONTENT,
                created_at: Some("2025-03-11T00:00:00.002Z"),
            },
        },
    )
    .await?;
    assert_eq!(settled.state, AdmissionState::Completed);
    assert!(!settled.already_settled);
    assert_eq!(
        thread_admission_depth(&fx.pool, "local", RAW_THREAD).await?,
        0
    );
    assert!(
        message_row(&fx.pool, "delete-live-admission-user")
            .await?
            .is_some()
    );
    assert!(
        message_row(&fx.pool, "delete-live-admission-assistant")
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn sweep_sees_messages_committed_by_parent_lock_holder()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, CONTROLLER_SESSION, "local").await?;
    for (thread, path, expected, lock_query) in [
        (
            RAW_THREAD,
            "/api/memory/threads/delete-race-raw?agentId=code-agent",
            json!({"result":"Thread deleted"}),
            "%LOCK TABLE scarlett_threads%",
        ),
        (CONTROLLER_THREAD, CONTROLLER_PATH, json!({"ok":true}), "%DELETE FROM scarlett_threads%"),
    ] {
        seed_thread(&fx.pool, thread, "local").await?;
        let mut blocker = Blocker::new(&fx.blocker).await?;
        blocker.lock_thread(thread).await?;
        insert_message_on(&mut blocker.tx, MSG, thread, "local", "user", CONTENT, AT).await?;
        let task = request(&fx.router, Method::DELETE, path, Body::empty());
        wait_blocked(&fx.observer, lock_query, blocker.pid).await?;
        blocker.tx.commit().await?;
        assert_eq!(join_bounded(task).await?, (StatusCode::OK, expected));
        assert!(
            message_row(&fx.pool, MSG).await?.is_none(),
            "delete missed a committed child: {path}"
        );
        let parent: Option<String> =
            sqlx::query_scalar("SELECT id FROM scarlett_threads WHERE id=$1")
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
    wait_blocked(&fx.observer, "%DELETE FROM scarlett_threads%", blocker.pid).await?;
    sqlx::query(r#"UPDATE scarlett_threads SET "resourceId"='changed' WHERE id=$1"#)
        .bind(CONTROLLER_THREAD)
        .execute(&mut *blocker.tx)
        .await?;
    blocker.tx.commit().await?;
    assert_eq!(
        join_bounded(task).await?,
        (StatusCode::NOT_FOUND, json!({"error":"Thread not found"}))
    );
    assert_eq!(message_row(&fx.pool, MSG).await?, Some(prior));
    let resource: String =
        sqlx::query_scalar(r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1"#)
            .bind(CONTROLLER_THREAD)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(resource, "changed");
    Ok(())
}

#[tokio::test]
async fn concurrent_thread_creation_is_serialized_before_delete() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    let mut blocker = Blocker::new(&fx.blocker).await?;
    sqlx::query(r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ",org_id,project_id) VALUES ($1,'local','new','{}'::jsonb,NOW(),NOW(),NOW(),NOW(),$2,$3)"#)
        .bind(RAW_THREAD)
        .bind(super::ORG)
        .bind(uuid::Uuid::parse_str(super::PROJECT)?)
        .execute(&mut *blocker.tx).await?;
    insert_message_on(&mut blocker.tx, MSG, RAW_THREAD, "local", "user", CONTENT, AT).await?;
    let task = request(&fx.router, Method::DELETE, "/api/memory/threads/delete-race-raw?agentId=code-agent", Body::empty());
    wait_blocked(&fx.observer, "%LOCK TABLE scarlett_threads%", blocker.pid).await?;
    blocker.tx.commit().await?;
    assert_eq!(join_bounded(task).await?.0, StatusCode::OK);
    assert!(message_row(&fx.pool, MSG).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn append_waiting_for_deleted_thread_does_not_create_orphan() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, RAW_THREAD, "local").await?;
    let mut blocker = Blocker::new(&fx.blocker).await?;
    sqlx::query("DELETE FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3")
        .bind(RAW_THREAD)
        .bind(super::ORG)
        .bind(uuid::Uuid::parse_str(super::PROJECT)?)
        .execute(&mut *blocker.tx).await?;
    let pool = fx.pool.clone();
    let writer = tokio::spawn(async move {
        let scope = scarlett_runtime::pg::memory_api::MemoryScope::new(super::ORG, uuid::Uuid::parse_str(super::PROJECT)?);
        let message = NewMessage { id: MSG, thread_id: RAW_THREAD, resource_id: "local", role: "user", content: CONTENT, created_at: Some(AT) };
        Ok::<_, Box<dyn Error + Send + Sync>>(scarlett_runtime::pg::memory_api::append_turn(&pool, &scope, &[message], None).await)
    });
    wait_blocked(&fx.observer, "%UPDATE scarlett_threads SET%", blocker.pid).await?;
    blocker.tx.commit().await?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(15), writer).await???;
    assert!(result.is_err());
    assert!(message_row(&fx.pool, MSG).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn missing_raw_parent_preserves_its_orphan() -> Result<(), Box<dyn Error + Send + Sync>> {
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
    assert!(message_row(&fx.pool, MSG).await?.is_some());
    Ok(())
}
