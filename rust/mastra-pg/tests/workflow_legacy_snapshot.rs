use std::time::{SystemTime, UNIX_EPOCH};

use mastra_pg::{
    workflow_legacy_snapshot::{
        PersistWorkflowSnapshot, load_workflow_snapshot_v1, persist_workflow_snapshot,
    },
    workflow_owner_leases::claim_run_ownership,
    workflow_write_fence::RunWriteFence,
};
use serde_json::{Value, json};
use sqlx::PgPool;

mod support;

async fn fixture_pool() -> Result<(PgPool, String, String), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let jsonb_schema = format!("mastra_snapshot_jsonb_{suffix}");
    let text_schema = format!("mastra_snapshot_text_{suffix}");
    for (schema, snapshot_type) in [(&jsonb_schema, "jsonb"), (&text_schema, "text")] {
        sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
            .execute(&pool)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE \"{schema}\".mastra_workflow_snapshot (
              workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
              snapshot {snapshot_type} NOT NULL, \"createdAt\" timestamptz NOT NULL,
              \"updatedAt\" timestamptz NOT NULL, \"createdAtZ\" timestamptz,
              \"updatedAtZ\" timestamptz, PRIMARY KEY (workflow_name, run_id))"
        ))
        .execute(&pool)
        .await?;
    }
    Ok((pool, jsonb_schema, text_schema))
}

fn input<'a>(
    workflow_name: &'a str,
    run_id: &'a str,
    resource_id: Option<&'a str>,
    snapshot: &'a Value,
    created_at: Option<&'a str>,
    updated_at: Option<&'a str>,
    expected_status: Option<Vec<String>>,
) -> PersistWorkflowSnapshot<'a> {
    PersistWorkflowSnapshot {
        workflow_name,
        run_id,
        resource_id,
        snapshot,
        created_at,
        updated_at,
        expected_status,
    }
}
#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn jsonb_upsert_guards_only_conflicts_and_preserves_update_contract()
-> Result<(), Box<dyn std::error::Error>> {
    // Given a JSONB v1 snapshot table, inserting with an unmet expected status still succeeds.
    let (pool, schema, _) = fixture_pool().await?;
    verify_jsonb_insert_and_conflict(&pool, &schema).await?;
    // When the existing status matches, the update applies and preserves creation metadata.
    verify_jsonb_update(&pool, &schema).await?;
    // Then the resource fallback and explicit timestamp mirrors remain correct.
    Ok(())
}

async fn verify_jsonb_insert_and_conflict(
    pool: &PgPool,
    schema: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let initial = json!({"status":"ready", "text":"before", "nul":"a\0b"});
    assert!(
        persist_workflow_snapshot(
            pool,
            schema,
            input(
                "wf",
                "jsonb-run",
                Some("resource-a"),
                &initial,
                Some("2024-01-02T03:04:05Z"),
                Some("2024-01-02T03:05:06Z"),
                Some(vec!["queued".to_owned()])
            ),
            None,
        )
        .await?
    );
    let loaded = load_workflow_snapshot_v1(pool, schema, "wf", "jsonb-run")
        .await?
        .ok_or("inserted v1 snapshot loads")?;
    assert_eq!(
        loaded,
        json!({"status":"ready", "text":"before", "nul":"ab"})
    );
    assert!(
        !persist_workflow_snapshot(
            pool,
            schema,
            input(
                "wf",
                "jsonb-run",
                Some("resource-b"),
                &json!({"status":"failed"}),
                None,
                None,
                Some(vec!["queued".to_owned()])
            ),
            None,
        )
        .await?
    );
    assert_eq!(
        load_workflow_snapshot_v1(pool, schema, "wf", "jsonb-run").await?,
        Some(loaded)
    );
    Ok(())
}

async fn verify_jsonb_update(
    pool: &PgPool,
    schema: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let updated = json!({"status":"running"});
    assert!(
        persist_workflow_snapshot(
            pool,
            schema,
            input(
                "wf",
                "jsonb-run",
                None,
                &updated,
                None,
                Some("2024-01-02T03:06:07Z"),
                Some(vec!["ready".to_owned()])
            ),
            None,
        )
        .await?
    );
    assert_eq!(
        load_workflow_snapshot_v1(pool, schema, "wf", "jsonb-run").await?,
        Some(updated)
    );
    let metadata: (Option<String>, bool, bool, bool) = sqlx::query_as(&format!(
        "SELECT \"resourceId\", \"createdAt\" = $1::timestamptz, \
         \"updatedAt\" = $2::timestamptz, \"updatedAt\" = \"updatedAtZ\" \
         FROM \"{schema}\".mastra_workflow_snapshot WHERE run_id = 'jsonb-run'"
    ))
    .bind("2024-01-02T03:04:05Z")
    .bind("2024-01-02T03:06:07Z")
    .fetch_one(pool)
    .await?;
    assert_eq!(metadata, (Some("resource-a".to_owned()), true, true, true));
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn text_column_loads_and_absent_timestamps_are_mirrored()
-> Result<(), Box<dyn std::error::Error>> {
    // Given a legacy TEXT snapshot column and omitted timestamps.
    let (pool, _, schema) = fixture_pool().await?;
    let snapshot = json!({"status":"legacy", "nested":{"value":7}});
    // When the public v1 persistence and load calls run.
    assert!(
        persist_workflow_snapshot(
            &pool,
            &schema,
            input("wf", "text-run", None, &snapshot, None, None, None),
            None,
        )
        .await?
    );
    assert!(
        !persist_workflow_snapshot(
            &pool,
            &schema,
            input(
                "wf",
                "text-run",
                None,
                &json!({"status":"rejected"}),
                None,
                None,
                Some(vec!["missing".to_owned()])
            ),
            None,
        )
        .await?
    );
    assert_eq!(
        load_workflow_snapshot_v1(&pool, &schema, "wf", "text-run").await?,
        Some(snapshot)
    );
    let mirrors: (bool, bool) = sqlx::query_as(&format!(
        "SELECT \"createdAt\" = \"createdAtZ\", \"updatedAt\" = \"updatedAtZ\" \
         FROM \"{schema}\".mastra_workflow_snapshot WHERE run_id = 'text-run'"
    ))
    .fetch_one(&pool)
    .await?;
    assert_eq!(mirrors, (true, true));
    let legacy_surrogate = r#"{"status":"surrogate","value":"\uD800","emoji":"\uD83D\uDE00"}"#;
    sqlx::query(&format!(
        "INSERT INTO \"{schema}\".mastra_workflow_snapshot \
         (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") \
         VALUES ($1, $2, $3, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"
    ))
    .bind("wf")
    .bind("surrogate-run")
    .bind(legacy_surrogate)
    .execute(&pool)
    .await?;
    assert_eq!(
        load_workflow_snapshot_v1(&pool, &schema, "wf", "surrogate-run").await?,
        Some(json!({"status":"surrogate", "value":"�", "emoji":"😀"}))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn stale_fence_rejects_snapshot_write_without_mutating_stored_value()
-> Result<(), Box<dyn std::error::Error>> {
    // Given a disposable owner table has a current ownership claim.
    let (pool, schema, _) = fixture_pool().await?;
    let run_id = format!(
        "legacy-snapshot-fence-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let claim =
        claim_run_ownership(&pool, &run_id, "snapshot-owner", 60_000, false, Some(0)).await?;
    let generation = claim
        .record
        .ok_or("ownership claim has a record")?
        .generation;
    let fence = RunWriteFence {
        run_id: &run_id,
        generation,
        owner_id: "snapshot-owner",
    };
    let original = json!({"status":"fenced"});
    assert!(
        persist_workflow_snapshot(
            &pool,
            &schema,
            input("wf", &run_id, None, &original, None, None, None),
            Some(fence),
        )
        .await?
    );
    // When ownership advances, the previous generation cannot overwrite the snapshot.
    assert!(
        claim_run_ownership(&pool, &run_id, "snapshot-owner-2", 60_000, true, None)
            .await?
            .acquired
    );
    let stale = persist_workflow_snapshot(
        &pool,
        &schema,
        input(
            "wf",
            &run_id,
            None,
            &json!({"status":"stale"}),
            None,
            None,
            None,
        ),
        Some(fence),
    )
    .await;
    // Then the conflict is surfaced and persisted data remains unchanged.
    assert!(matches!(
        stale,
        Err(
            mastra_pg::workflow_legacy_snapshot::WorkflowLegacySnapshotError::Fence(
                mastra_pg::workflow_write_fence::WorkflowWriteFenceError::Conflict { .. }
            )
        )
    ));
    assert_eq!(
        load_workflow_snapshot_v1(&pool, &schema, "wf", &run_id).await?,
        Some(original)
    );
    Ok(())
}
