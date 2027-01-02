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
