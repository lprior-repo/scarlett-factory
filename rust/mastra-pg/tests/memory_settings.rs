//! Live PostgreSQL checks for the memory-settings store, against the schema from
//! `shipped-h2/rust/parity/whole-schema-intake-integrations.sql` (the `memory_settings` table and
//! its unique `(org_id, user_id)` index).

mod support;

use mastra_memory::om::config_routes::OmSettingsStore;
use mastra_pg::memory_settings::{PgOmSettingsStore, get_record, patch_record};
use serde_json::{Map, Value, json};

const SCHEMA: &str = r#"
CREATE TABLE public.memory_settings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    observer_model_id text,
    reflector_model_id text,
    observation_threshold integer,
    reflection_threshold integer,
    observe_attachments jsonb,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE UNIQUE INDEX memory_settings_org_user_key ON public.memory_settings (org_id, user_id);
"#;

fn patch(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn absent_row_reads_as_none_and_first_patch_writes_only_present_knobs()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        assert_eq!(get_record(&pool, "org", "user").await?, None);

        let stored = patch_record(
            &pool,
            "org",
            "user",
            &patch(json!({"observerModelId": "m-obs", "observationThreshold": 40})),
        )
        .await?;

        assert_eq!(stored["orgId"], "org");
        assert_eq!(stored["userId"], "user");
        assert_eq!(stored["observerModelId"], "m-obs");
        assert_eq!(stored["reflectorModelId"], Value::Null);
        assert_eq!(stored["observationThreshold"], 40);
        assert_eq!(stored["reflectionThreshold"], Value::Null);
        assert_eq!(stored["observeAttachments"], Value::Null);
        assert_eq!(stored["createdAt"], stored["updatedAt"]);
        let created = stored["createdAt"].as_str().unwrap_or_default();
        assert_eq!(created.len(), 24, "ISO-8601 with milliseconds: {created}");
        assert!(created.ends_with('Z'), "UTC suffix: {created}");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn later_patch_keeps_absent_knobs_and_null_clears_one()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        patch_record(
            &pool,
            "org",
            "user",
            &patch(json!({
                "observerModelId": "m-obs",
                "reflectorModelId": "m-ref",
                "reflectionThreshold": 80,
                "observeAttachments": {"images": true}
            })),
        )
        .await?;

        let after = patch_record(
            &pool,
            "org",
            "user",
            &patch(json!({"reflectorModelId": null, "observationThreshold": 12})),
        )
        .await?;

        assert_eq!(after["observerModelId"], "m-obs", "absent knob untouched");
        assert_eq!(
            after["reflectorModelId"],
            Value::Null,
            "explicit null clears"
        );
        assert_eq!(after["observationThreshold"], 12);
        assert_eq!(after["reflectionThreshold"], 80, "absent knob untouched");
        assert_eq!(after["observeAttachments"], json!({"images": true}));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn wrong_json_type_is_rejected_before_any_write() -> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        let rejected = patch_record(
            &pool,
            "org",
            "user",
            &patch(json!({"observationThreshold": "40"})),
        )
        .await;
        assert!(rejected.is_err(), "string threshold must not be coerced");
        assert_eq!(get_record(&pool, "org", "user").await?, None);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn sync_store_adapter_round_trips_through_the_runtime()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        // The routes call the sync store from a runtime worker, as this test does.
        let store = PgOmSettingsStore::new(pool, tokio::runtime::Handle::current());
        store.ensure_ready()?;
        assert_eq!(store.get("org", "user")?, None);
        store.patch("org", "user", patch(json!({"reflectorModelId": "m-ref"})))?;
        let record = store.get("org", "user")?.unwrap_or(Value::Null);
        assert_eq!(record["reflectorModelId"], "m-ref");
        Ok(())
    })
    .await
}
