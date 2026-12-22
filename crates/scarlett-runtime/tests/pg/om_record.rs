use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use scarlett_runtime::memory::om::record::ObservationalMemoryRecord;
use scarlett_runtime::pg::om_record::{
    InitializeInput, get_observational_memory, initialize_observational_memory,
    insert_observational_memory_record,
};
use serde_json::{Value, json};

#[path = "support/mod.rs"]
mod support;

const OM_SCHEMA: &str = include_str!("fixtures/om_lifecycle/schema.sql");

fn unique(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{prefix}-{nanos}")
}

fn config() -> Value {
    json!({"scope": "thread", "observation": {"messageTokens": 500}})
}

fn initialize<'a>(
    id: &'a str,
    config: &'a Value,
    thread_id: Option<&'a str>,
    resource_id: &'a str,
) -> InitializeInput<'a> {
    InitializeInput {
        id,
        now_ms: 1_767_225_600_123,
        scope: "thread",
        thread_id,
        resource_id,
        config,
        observed_timezone: Some("UTC"),
    }
}

#[tokio::test]
async fn initialize_returns_the_existing_record_on_repeat() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database(OM_SCHEMA, |pool| async move {
        let thread = unique("om-thread");
        let resource = unique("om-resource");
        let config = config();
        let first_id = unique("first-id");
        let second_id = unique("second-id");

        let first = initialize_observational_memory(
            &pool,
            initialize(&first_id, &config, Some(&thread), &resource),
        )
        .await?;
        let second = initialize_observational_memory(
            &pool,
            initialize(&second_id, &config, Some(&thread), &resource),
        )
        .await?;

        assert_eq!(first.id, first_id);
        assert_eq!(second.id, first_id);
        assert_eq!(first.generation_count, 0);
        assert_eq!(first.thread_id.as_deref(), Some(thread.as_str()));
        assert_eq!(first.config, config);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_initializers_agree_on_one_record() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database(OM_SCHEMA, |pool| async move {
        let thread = unique("om-race");
        let resource = unique("om-resource");
        let config = config();

        let left_id = unique("left-id");
        let right_id = unique("right-id");
        let (left, right) = tokio::join!(
            initialize_observational_memory(
                &pool,
                initialize(&left_id, &config, Some(&thread), &resource),
            ),
            initialize_observational_memory(
                &pool,
                initialize(&right_id, &config, Some(&thread), &resource),
            ),
        );

        let left = left?;
        let right = right?;
        assert_eq!(left.id, right.id);
        let stored = get_observational_memory(&pool, Some(&thread), &resource).await?;
        assert_eq!(stored.map(|record| record.id), Some(left.id));
        Ok(())
    })
    .await
}

#[tokio::test]
async fn resource_scope_and_thread_scope_do_not_see_each_other() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database(OM_SCHEMA, |pool| async move {
        let resource = unique("om-resource");
        let thread = unique("om-thread");
        let config = config();

        let resource_record = initialize_observational_memory(
            &pool,
            initialize(&unique("resource-id"), &config, None, &resource),
        )
        .await?;

        assert_eq!(resource_record.thread_id, None);
        let by_resource = get_observational_memory(&pool, None, &resource).await?;
        assert_eq!(by_resource, Some(resource_record));
        let by_thread = get_observational_memory(&pool, Some(&thread), &resource).await?;
        assert_eq!(by_thread, None);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn get_returns_the_newest_generation() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database(OM_SCHEMA, |pool| async move {
        let resource = unique("om-resource");
        let config = config();
        let base = initialize_observational_memory(
            &pool,
            initialize(&unique("gen-0"), &config, None, &resource),
        )
        .await?;

        let newer = ObservationalMemoryRecord {
            id: unique("gen-1"),
            generation_count: 1,
            active_observations: "reflected".to_owned(),
            created_at_ms: base.created_at_ms + 1_000,
            updated_at_ms: base.created_at_ms + 1_000,
            ..base.clone()
        };
        insert_observational_memory_record(&pool, &newer).await?;

        let latest = get_observational_memory(&pool, None, &resource).await?;
        assert_eq!(latest, Some(newer));
        Ok(())
    })
    .await
}

#[tokio::test]
async fn full_record_round_trips_through_the_table() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database(OM_SCHEMA, |pool| async move {
        let resource = unique("om-resource");
        let thread = unique("om-thread");
        let record = ObservationalMemoryRecord {
            id: unique("om-record"),
            scope: "thread".to_owned(),
            thread_id: Some(thread.clone()),
            resource_id: resource.clone(),
            created_at_ms: 1_767_225_600_123,
            updated_at_ms: 1_767_225_660_456,
            last_observed_at_ms: Some(1_767_225_630_789),
            origin_type: "reflection".to_owned(),
            generation_count: 3,
            active_observations: "Date: 2026-12-07\n* 🔴 user prefers Rust".to_owned(),
            buffered_observation_chunks: Some(json!([{"id": "chunk-1", "tokens": 42}])),
            buffered_observations: Some("Date: 2026-12-07\n* 🟠 pending observation".to_owned()),
            buffered_observation_tokens: Some(73),
            buffered_reflection: Some("reflected text".to_owned()),
            buffered_reflection_tokens: Some(17),
            buffered_reflection_input_tokens: Some(91),
            reflected_observation_line_count: Some(5),
            total_tokens_observed: 12_000,
            observation_token_count: 640,
            pending_message_tokens: 120,
            is_reflecting: true,
            is_observing: false,
            is_buffering_observation: true,
            is_buffering_reflection: false,
            last_buffered_at_tokens: 900,
            last_buffered_at_time_ms: Some(1_767_225_640_001),
            config: json!({"scope": "resource", "observation": {"messageTokens": 30000}}),
            metadata: Some(json!({"source": "fixture"})),
            observed_message_ids: Some(json!(["m1", "m2"])),
            observed_timezone: Some("America/Chicago".to_owned()),
            superseded_by: None,
        };
        insert_observational_memory_record(&pool, &record).await?;

        let stored = get_observational_memory(&pool, Some(&thread), &resource).await?;
        assert_eq!(stored, Some(record));
        Ok(())
    })
    .await
}
