use super::tests::{
    PROJECT_A, PROJECT_B, get_json, get_json_as, reads_fixture, seed_approval_snapshot, seed_goal,
    seed_journal_run_in, seed_thread, seed_thread_in, suspended_snapshot,
};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request as HttpRequest, StatusCode, header};
use chrono::{DateTime, Utc};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::error::Error;
use tower::ServiceExt;

#[tokio::test]
async fn suspended_listing_only_returns_actionable_calls() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = reads_fixture(&db).await?;
    seed_thread(&pool, "pending-thread", "local").await?;
    for (id, patch) in [
        ("null", json!({"approved":null})),
        ("done", json!({"approved":true})),
        ("unknown", json!({"executionUncertain":true})),
    ] {
        seed_approval_snapshot(&pool, id, "pending-thread", "local", PROJECT_A).await?;
        sqlx::query(
            "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,
             '{calls,0}', (snapshot#>'{calls,0}') || $2::jsonb) WHERE run_id=$1",
        )
        .bind(id)
        .bind(patch)
        .execute(&pool)
        .await?;
    }
    let (status, body) = get_json(&router, "/api/agents/code-agent/suspended-runs").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["runs"][0]["runId"], "null");
    assert_eq!(body["runs"][0]["toolCalls"][0]["toolCallId"], "call-approval");
    Ok(())
}

#[tokio::test]
async fn project_header_hides_threads_and_runs_owned_by_another_project()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = reads_fixture(&db).await?;

    seed_thread(&pool, "thread-a", "local").await?;
    seed_thread_in(&pool, "thread-b", "local", PROJECT_B).await?;
    seed_goal(&pool, "thread-a", json!({"objective": "Ship release"})).await?;

    let created = DateTime::parse_from_rfc3339("2026-12-15T10:04:00Z")?.with_timezone(&Utc);
    let updated = DateTime::parse_from_rfc3339("2026-12-15T10:05:00Z")?.with_timezone(&Utc);
    seed_journal_run_in(
        &pool,
        "agentic-loop",
        "run-a",
        "local",
        suspended_snapshot(
            "code-agent",
            "thread-a",
            "local",
            "call-1",
            "ask_user",
            "approve?",
            false,
        ),
        created,
        updated,
        PROJECT_A,
    )
    .await?;
    seed_journal_run_in(
        &pool,
        "agentic-loop",
        "run-b",
        "local",
        suspended_snapshot(
            "code-agent",
            "thread-b",
            "local",
            "call-2",
            "ask_user",
            "approve?",
            false,
        ),
        created,
        updated,
        PROJECT_B,
    )
    .await?;
    seed_approval_snapshot(&pool, "approval-a", "thread-a", "local", PROJECT_A).await?;
    seed_approval_snapshot(&pool, "approval-b", "thread-b", "local", PROJECT_B).await?;

    let (status, body) = get_json_as(
        &router,
        "/api/agents/code-agent/threads/thread-a/objective",
        PROJECT_B,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body, json!({"error": "Thread not found"}));

    let (status, body) = get_json_as(
        &router,
        "/api/agents/code-agent/suspended-runs?threadId=thread-a",
        PROJECT_B,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, json!({"error": "Access denied: thread not found"}));

    let (status, body) = get_json_as(
        &router,
        "/api/agents/code-agent/suspended-runs?threadId=missing-thread",
        PROJECT_B,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, json!({"error": "Access denied: thread not found"}));

    let (status, body) =
        get_json_as(&router, "/api/agents/code-agent/suspended-runs", PROJECT_B).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut ids: Vec<&str> = body["runs"]
        .as_array()
        .ok_or("runs array missing")?
        .iter()
        .map(|run| run["runId"].as_str().ok_or("runId missing"))
        .collect::<Result<_, _>>()?;
    ids.sort_unstable();
    assert_eq!(ids, vec!["approval-b", "run-b"]);
    assert_eq!(body["total"], json!(2));

    let (status, body) = get_json(&router, "/api/agents/code-agent/suspended-runs").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut ids: Vec<&str> = body["runs"]
        .as_array()
        .ok_or("runs array missing")?
        .iter()
        .map(|run| run["runId"].as_str().ok_or("runId missing"))
        .collect::<Result<_, _>>()?;
    ids.sort_unstable();
    assert_eq!(ids, vec!["approval-a", "run-a"]);
    assert_eq!(body["total"], json!(2));

    let (status, body) =
        get_json(&router, "/api/agents/code-agent/threads/thread-a/objective").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["goal"]["objective"], json!("Ship release"));
    Ok(())
}

#[tokio::test]
async fn foreign_project_cannot_claim_or_see_another_projects_pending_approval()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = reads_fixture(&db).await?;
    let tenant_b = scarlett_runtime::pg::memory_api::MemoryScope::new("local", PROJECT_B);

    seed_thread_in(&pool, "thread-a", "local", PROJECT_A).await?;
    seed_thread_in(&pool, "thread-b", "local", PROJECT_B).await?;
    seed_approval_snapshot(&pool, "approval-a", "thread-a", "local", PROJECT_A).await?;
    seed_approval_snapshot(&pool, "approval-b", "thread-b", "local", PROJECT_B).await?;

    let claim = crate::units::agent_generate::approval::claim;
    let body = json!({"runId": "approval-a", "toolCallId": "call-approval"});
    let foreign = claim(&pool, "local", "code-agent", &body, true, &tenant_b).await;
    let error = foreign
        .err()
        .ok_or("foreign claim unexpectedly succeeded")?;
    assert!(matches!(
        error,
        crate::units::agent_generate::approval::ClaimError::Missing
    ));

    let missing = claim(
        &pool,
        "local",
        "code-agent",
        &json!({"runId": "missing-run", "toolCallId": "call-approval"}),
        true,
        &tenant_b,
    )
    .await;
    let missing_error = missing
        .err()
        .ok_or("missing claim unexpectedly succeeded")?;
    assert!(matches!(
        missing_error,
        crate::units::agent_generate::approval::ClaimError::Missing
    ));

    let untouched: Value = sqlx::query_scalar(
        "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL)
    .bind("approval-a")
    .fetch_one(&pool)
    .await?;
    assert_eq!(untouched["status"], json!("suspended"));
    assert!(untouched["calls"][0]["approved"].is_null());

    let (_, body) = get_json_as(
        &router,
        "/api/agents/code-agent/suspended-runs",
        tenant_b.project_id(),
    )
    .await?;
    let ids: Vec<&str> = body["runs"]
        .as_array()
        .ok_or("runs array missing")?
        .iter()
        .map(|run| run["runId"].as_str().ok_or("runId missing"))
        .collect::<Result<_, _>>()?;
    assert_eq!(ids, vec!["approval-b"]);

    let (_, body) = get_json(&router, "/api/agents/code-agent/suspended-runs").await?;
    let ids: Vec<&str> = body["runs"]
        .as_array()
        .ok_or("runs array missing")?
        .iter()
        .map(|run| run["runId"].as_str().ok_or("runId missing"))
        .collect::<Result<_, _>>()?;
    assert_eq!(ids, vec!["approval-a"]);
    Ok(())
}
