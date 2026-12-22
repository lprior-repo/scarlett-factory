use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use scarlett_runtime::pg::workflow_schema::initialize_workflow_schema_in;
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

fn unique_schema(label: &str) -> Result<String, Box<dyn Error>> {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok(format!(
        "workflow_schema_{label}_{}_{}",
        std::process::id(),
        nonce
    ))
}

async fn create_legacy_tables(pool: &PgPool, schema: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(&format!(
        "CREATE SCHEMA \"{schema}\"; CREATE TABLE \"{schema}\".scarlett_workflow_snapshot (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, snapshot TEXT NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, \"updatedAt\" TIMESTAMP NOT NULL, UNIQUE(workflow_name, run_id)); CREATE TABLE \"{schema}\".scarlett_workflow_runs (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, \"resourceId\" TEXT, \"threadId\" TEXT, status TEXT NOT NULL, header JSONB NOT NULL, \"lastSeq\" INTEGER NOT NULL, \"startStateSeq\" INTEGER NOT NULL, \"stateShared\" BOOLEAN NOT NULL, \"runToken\" TEXT NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(), \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW(), PRIMARY KEY(workflow_name, run_id)); CREATE TABLE \"{schema}\".scarlett_workflow_run_entries (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, step_id TEXT, payload JSONB, PRIMARY KEY(workflow_name, run_id, seq))"
    ))
    .execute(pool)
    .await?;
    sqlx::raw_sql(&format!(
        "INSERT INTO \"{schema}\".scarlett_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") VALUES ('legacy-flow', 'legacy-run', '{{\"status\":\"suspended\",\"agentId\":\"legacy-agent\",\"owner\":\"legacy-owner\"}}', NOW(), NOW()); INSERT INTO \"{schema}\".scarlett_workflow_runs (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \"stateShared\", \"runToken\", \"createdAt\", \"updatedAt\") VALUES ('legacy-flow', 'legacy-run', 'suspended', '{{}}', 7, 3, false, 'legacy-token', NOW(), NOW()); INSERT INTO \"{schema}\".scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, payload) VALUES ('legacy-flow', 'legacy-run', 7, 'state', '{{\"kept\":true}}')"
    ))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn initializes_fresh_schema_and_additively_upgrades_legacy_rows() -> Result<(), Box<dyn Error>>
{
    let pool = support::pool().await?;
    let fresh = unique_schema("fresh")?;
    let legacy = unique_schema("legacy")?;
    let (first, second) = tokio::join!(
        initialize_workflow_schema_in(&pool, &fresh),
        initialize_workflow_schema_in(&pool, &fresh)
    );
    first?;
    second?;
    create_legacy_tables(&pool, &legacy).await?;
    initialize_workflow_schema_in(&pool, &legacy).await?;

    let fresh_snapshot_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_snapshot' AND column_name = 'snapshot'",
    )
    .bind(&fresh)
    .fetch_one(&pool)
    .await?;
    assert_eq!(fresh_snapshot_type, "jsonb");
    let fresh_indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = $1 AND tablename = 'scarlett_workflow_snapshot'",
    )
    .bind(&fresh)
    .fetch_all(&pool)
    .await?;
    assert!(
        fresh_indexes
            .iter()
            .any(|definition| definition.contains("UNIQUE")
                && definition.contains("(workflow_name, run_id)"))
    );
    assert!(
        fresh_indexes
            .iter()
            .any(|definition| definition.contains("(workflow_name, \"createdAt\" DESC)"))
    );
    assert!(
        fresh_indexes.iter().any(|definition| {
            definition.contains("(workflow_name,")
                && definition.contains("snapshot ->> 'status'")
                && definition.ends_with(", \"createdAt\" DESC)")
        }),
        "missing status index: {fresh_indexes:?}"
    );
    assert!(
        fresh_indexes
            .iter()
            .any(|definition| definition.contains("jsonb_path_query_first"))
    );

    let legacy_snapshot_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_snapshot' AND column_name = 'snapshot'",
    )
    .bind(&legacy)
    .fetch_one(&pool)
    .await?;
    assert_eq!(legacy_snapshot_type, "text");
    let legacy_value: String = sqlx::query_scalar(
        &format!("SELECT snapshot FROM \"{legacy}\".scarlett_workflow_snapshot WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"),
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        legacy_value,
        r#"{"status":"suspended","agentId":"legacy-agent","owner":"legacy-owner"}"#
    );
    let legacy_running: bool = sqlx::query_scalar(&format!(
        "SELECT (snapshot::jsonb)->>'status' = 'running' FROM \"{legacy}\".scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND (snapshot::jsonb)->>'agentId'=$3 AND (snapshot::jsonb)->>'owner'=$4"
    ))
    .bind("legacy-flow")
    .bind("legacy-run")
    .bind("legacy-agent")
    .bind("legacy-owner")
    .fetch_one(&pool)
    .await?;
    assert!(!legacy_running);
    let keeps_legacy_dates: bool = sqlx::query_scalar(&format!(
        "SELECT \"createdAtZ\" IS NULL AND \"updatedAtZ\" IS NULL FROM \"{legacy}\".scarlett_workflow_snapshot WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"
    )).fetch_one(&pool).await?;
    assert!(keeps_legacy_dates);
    let resource_id_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_snapshot' AND column_name = 'resourceId')",
    )
    .bind(&legacy)
    .fetch_one(&pool)
    .await?;
    assert!(resource_id_exists);
    let run_state: (i32, i32, i32) = sqlx::query_as(
        &format!("SELECT \"stateSeq\", \"statePatchCount\", \"statePatchBytes\" FROM \"{legacy}\".scarlett_workflow_runs WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"),
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_state, (0, 0, 0));
    let entry: (i32, serde_json::Value) = sqlx::query_as(
        &format!("SELECT seq, payload FROM \"{legacy}\".scarlett_workflow_run_entries WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"),
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(entry, (7, serde_json::json!({"kept": true})));
    sqlx::query(&format!("DROP SCHEMA \"{fresh}\" CASCADE"))
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{legacy}\" CASCADE"))
        .execute(&pool)
        .await?;
    Ok(())
}
