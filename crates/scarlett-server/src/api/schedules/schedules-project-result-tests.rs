use super::{TriggerOutcome, agent_result};
use serde_json::json;
use axum::http::{Method, StatusCode};

#[tokio::test]
async fn unpublished_agent_is_not_dispatched() -> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = super::super::tests::mounted_router().await?;
    let (status, _) = super::super::tests::request(&router, Method::POST, "/api/stored/agents", Some(json!({
        "id":"scheduled-draft-check", "name":"Scheduled agent", "instructions":"Answer",
        "model":{"provider":"openai","name":"gpt-4o-mini"}, "autoPublish":true
    }))).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, schedule) = super::super::tests::request(&router, Method::POST, "/api/schedules", Some(json!({
        "id":"draft-check", "agentId":"scheduled-draft-check", "prompt":"Hello",
        "runAt":chrono::Utc::now().timestamp_millis() + 60_000
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{schedule}");
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let project = uuid::Uuid::parse_str(super::super::tests::PROJECT)?;
    sqlx::query("UPDATE public.scarlett_agents SET status='draft' WHERE id=$1 AND org_id=$2 AND project_id=$3")
        .bind("scheduled-draft-check").bind("local").bind(project)
        .execute(&pool).await?;
    let scope = super::ProjectScope { org: "local".to_owned(), project };
    let target = super::AgentTarget {
        agent_id: "scheduled-draft-check".to_owned(), prompt: "Hello".to_owned(), name: None,
        thread_id: None, resource_id: None, signal_type: None, tag_name: None,
        attributes: None, if_active: None, if_idle: None, provider_options: None,
    };
    let fire = super::Fire { schedule_id: "agent_draft-check".to_owned(), claim_id: "claim-draft".to_owned(), scheduled_fire_at: 0, trigger_kind: scarlett_schedules::domain::TriggerKind::Manual };
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let outcome = super::fire_agent(&storage, &scope, &target, &fire).await?;
    assert_eq!(outcome.outcome, TriggerOutcome::Failed);
    assert!(outcome.run_id.is_none());
    assert_eq!(outcome.error.as_deref(), Some("Scheduled agent is no longer available to its owner"));
    Ok(())
}

#[tokio::test]
async fn private_agent_of_another_owner_cannot_be_scheduled() -> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = super::super::tests::mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let project = uuid::Uuid::parse_str(super::super::tests::PROJECT)?;
    sqlx::query(r#"INSERT INTO public.scarlett_agents (id, status, "authorId", visibility, "createdAt", "updatedAt", org_id, project_id) VALUES ('private-schedule-agent', 'published', 'another-owner', 'private', now(), now(), 'local', $1)"#)
        .bind(project).execute(&pool).await?;
    let (status, body) = super::super::tests::request(&router, Method::POST, "/api/schedules", Some(json!({
        "id":"private-check", "agentId":"private-schedule-agent", "prompt":"Hello",
        "runAt":chrono::Utc::now().timestamp_millis() + 60_000
    }))).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = super::super::tests::request(&router, Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schedules"], json!([]));
    Ok(())
}

#[test]
fn agent_error_with_partial_text_is_not_recorded_as_success() {
    let failed = agent_result(&json!({
        "runId": "claim-1",
        "text": "partial response",
        "finishReason": "error"
    }), "claim-1");
    assert_eq!(failed.outcome, TriggerOutcome::Failed);
    assert!(failed.run_id.is_none());

    let completed = agent_result(&json!({
        "runId": "claim-1",
        "text": "complete response",
        "finishReason": "stop"
    }), "claim-1");
    assert_eq!(completed.outcome, TriggerOutcome::Succeeded);
    assert_eq!(completed.run_id.as_deref(), Some("claim-1"));
}
