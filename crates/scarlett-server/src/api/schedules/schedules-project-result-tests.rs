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
    let principal = super::ApiPrincipal::local(vec![project], Some(project));
    let outcome = super::fire_agent(&storage, &scope, principal, &target, &fire, None).await?;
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

#[tokio::test]
async fn schedule_catalog_honors_explicit_grants_for_private_agents() -> Result<(), Box<dyn std::error::Error>> {
    use super::{Principal, ProductionCatalog, ProjectScope, Projects, TargetAccess, TargetCatalog, TargetKind};
    let (db, _) = super::super::tests::mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let project = super::super::tests::PROJECT.parse()?;
    sqlx::query(r#"INSERT INTO public.scarlett_agents (id, status, "authorId", visibility, "createdAt", "updatedAt", org_id, project_id) VALUES ('private-target', 'published', 'agent-owner', 'private', now(), now(), 'local', $1)"#)
        .bind(project).execute(&pool).await?;
    let scope = ProjectScope { org: "local".to_owned(), project };
    let catalog = ProductionCatalog { pool };
    let mut delegate = Principal { org: scope.org.clone(), user: "delegate".to_owned(), projects: Projects::Any, scopes: vec![], admin: false, resource_id: None };
    assert!(!catalog.authorize(&scope, &delegate, TargetKind::Agent, "private-target", TargetAccess::Execute).await?);
    delegate.scopes.push("stored-agents:read:private-target".to_owned());
    assert!(catalog.authorize(&scope, &delegate, TargetKind::Agent, "private-target", TargetAccess::Read).await?);
    assert!(!catalog.authorize(&scope, &delegate, TargetKind::Agent, "private-target", TargetAccess::Execute).await?);
    delegate.scopes.push("stored-agents:execute:private-target".to_owned());
    catalog.require(&scope, &delegate, TargetKind::Agent, "private-target").await?;
    delegate.scopes.clear();
    delegate.admin = true;
    catalog.require(&scope, &delegate, TargetKind::Agent, "private-target").await?;
    Ok(())
}

#[tokio::test]
async fn authenticated_schedule_creator_cannot_see_another_owners_private_agent() -> Result<(), Box<dyn std::error::Error>> {
    use crate::units::contract::principal::{CredentialKind, CredentialStore, IssueCredential};
    use tower::ServiceExt;
    let (db, router) = super::super::tests::mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let project = super::super::tests::PROJECT.parse()?;
    for (id, owner) in [("own-target", "creator"), ("foreign-target", "another-user")] {
        sqlx::query(r#"INSERT INTO public.scarlett_agents (id,status,"authorId",visibility,"createdAt","updatedAt",org_id,project_id) VALUES ($1,'published',$2,'private',now(),now(),'local',$3)"#)
            .bind(id).bind(owner).bind(project).execute(&pool).await?;
    }
    let now = jiff::Timestamp::now();
    let credential = CredentialStore::new(pool.clone()).issue(IssueCredential {
        kind: CredentialKind::Token, org_id: "local", user_id: "creator", project_ids: &[project],
        default_project_id: Some(project), run_id: None, sandbox_inventory: false, run_tools: false,
        expires_at: now.checked_add(jiff::SignedDuration::from_secs(600))?, now,
    }).await?;
    let run_at = chrono::Utc::now().timestamp_millis() + 60_000;
    for (target, expected) in [("foreign-target", StatusCode::NOT_FOUND), ("own-target", StatusCode::OK)] {
        let request = axum::http::Request::post("/api/schedules")
            .header("authorization", format!("Bearer {}", credential.token))
            .header("x-scarlett-project", project.to_string())
            .header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"id":target,"agentId":target,"runAt":run_at,"prompt":"Hello"}).to_string()))?;
        assert_eq!(router.clone().oneshot(request).await?.status(), expected);
    }
    let owners: Vec<String> = sqlx::query_scalar("SELECT owner_user_id FROM public.scarlett_schedules WHERE org_id = 'local' AND project_id = $1")
        .bind(project).fetch_all(&pool).await?;
    assert_eq!(owners, ["creator"]);
    let revoked = CredentialStore::new(pool.clone()).revoke(credential.id, "local", jiff::Timestamp::now()).await?;
    assert!(revoked);
    sqlx::query("UPDATE public.scarlett_schedules SET next_fire_at = 0, run_at = 0 WHERE owner_user_id = 'creator' AND project_id = $1")
        .bind(project).execute(&pool).await?;
    let scope = super::ProjectScope { org: "local".to_owned(), project };
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    assert_eq!(super::service(&storage).dispatch_due(&scope).await?, 1);
    let outcome: (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT outcome, run_id, error FROM public.scarlett_schedule_triggers WHERE org_id = 'local' AND project_id = $1",
    ).bind(project).fetch_one(&pool).await?;
    assert_eq!(outcome, ("failed".to_owned(), None, Some("Scheduled owner no longer has access to the project".to_owned())));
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
