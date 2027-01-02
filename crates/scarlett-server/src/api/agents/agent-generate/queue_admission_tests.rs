use super::*;
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;

#[test]
fn recovered_agent_identity_survives_reserved_path_characters() {
    let identity = "review/agent ?#%+";
    let path = recovered_agent_path(identity);
    let (encoded, action) = super::super::parse_path(&path).expect("valid recovery route");
    assert_eq!(action, "generate");
    assert_eq!(crate::units::workflows::run_detail::decode_segment(encoded).as_ref(), identity);
}

#[tokio::test]
async fn recovered_dispatch_resolves_agent_with_space_in_id() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let project = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO scarlett_agents (id,status,"activeVersionId","authorId","createdAt","updatedAt",org_id,project_id) VALUES ('recovery agent','published','recovery-agent-v1','local',now(),now(),'local',$1)"#)
        .bind(project).execute(&storage.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"requestContextSchema","createdAt",org_id,project_id) VALUES ('recovery-agent-v1','recovery agent',1,'Recovery','Test',$1,$2,now(),'local',$3)"#)
        .bind(json!({"provider":"openai","name":"gpt-4o-mini"}))
        .bind(json!({"type":"object","properties":{"region":{"type":"string"}},"required":["region"]}))
        .bind(project).execute(&storage.pool).await?;
    let work = queue_store::Work {
        scope: MemoryScope::new("local", project),
        run_id: "recovery-run".to_owned(),
        agent_id: "recovery agent".to_owned(),
        owner: "local".to_owned(),
        resource_id: "recovery-resource".to_owned(),
        thread_id: "recovery-thread".to_owned(),
        signal_id: "recovery-signal".to_owned(),
        signal: json!({"type":"user","contents":"hello"}),
        input: json!({"messages":"hello","requestContext":{}}),
        expose_signal: false,
        attempts: 1,
        attempt_id: Uuid::new_v4(),
    };
    let response = dispatch_recovered(&storage, &work, &RecoveryDispatch::default()).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1_048_576).await?;
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["issues"][0]["field"], "requestContext.region", "{body}");
    Ok(())
}

#[tokio::test]
async fn new_thread_admission_excludes_concurrent_runs_for_both_thread_forms()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let scope = MemoryScope::new("local", Uuid::new_v4());
    let headers = HeaderMap::new();
    let string = json!({"memory":{"resource":"admission-resource","thread":"new-thread"}});
    let object = json!({"memory":{"resource":"admission-resource","thread":{"id":"new-thread"}}});
    let first = direct(
        &storage,
        &scope,
        "agent",
        &string,
        "first",
        "openai/model",
        &headers,
    )
    .await
    .map_err(|response| format!("first admission: {}", response.status()))?;
    let second = direct(
        &storage,
        &scope,
        "agent",
        &object,
        "second",
        "openai/model",
        &headers,
    )
    .await;
    assert!(matches!(second, Err(response) if response.status() == StatusCode::CONFLICT));
    drop(first);
    let third = direct(
        &storage,
        &scope,
        "agent",
        &object,
        "third",
        "openai/model",
        &headers,
    )
    .await;
    assert!(third.is_ok());
    Ok(())
}
