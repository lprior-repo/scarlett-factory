use super::*;
use scarlett_runtime::pg::{
    memory_api::{self, MemoryScope},
    om_record::{self, InitializeInput},
    scarlett_memory::{NewMessage, Order},
};

#[tokio::test]
async fn scoped_memory_preserves_message_and_observation_timestamps() -> TestResult {
    let fx = fixture().await?;
    seed_thread(&fx).await?;
    let scope = MemoryScope::new("local", uuid::Uuid::parse_str(V1_PROJECT)?);
    let config = json!({});
    let observed = om_record::initialize_observational_memory_tenant_scoped(
        &fx.pool,
        &scope,
        InitializeInput {
            id: "timestamp-observation",
            now_ms: 1_700_000_000_123,
            scope: "thread",
            thread_id: Some(THREAD),
            resource_id: RESOURCE,
            config: &config,
            observed_timezone: Some("UTC"),
        },
    )
    .await?;
    assert_eq!(observed.created_at_ms, 1_700_000_000_123);
    let loaded = om_record::get_observational_memory_tenant_scoped(
        &fx.pool, &scope, Some(THREAD), RESOURCE,
    )
    .await?
    .ok_or("missing observation")?;
    assert_eq!(loaded.created_at_ms, 1_700_000_000_123);
    assert_eq!(loaded.last_observed_at_ms, None);
    let content = r#"{"format":2,"parts":[{"type":"text","text":"Remember this"}]}"#;
    memory_api::append_turn(
        &fx.pool,
        &scope,
        &[NewMessage {
            id: "timestamp-message",
            thread_id: THREAD,
            resource_id: RESOURCE,
            role: "user",
            content,
            created_at: Some("2023-11-14T22:13:20.123Z"),
        }],
        None,
    )
    .await?;
    let messages = memory_api::list_messages(&fx.pool, &scope, THREAD, RESOURCE, 0, 10, Order::Asc).await?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["createdAt"], "2023-11-14T22:13:20.123Z");
    assert_eq!(messages[0]["content"]["parts"][0]["text"], "Remember this");
    Ok(())
}
