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

async fn create_older_tables(pool: &PgPool, schema: &str) -> Result<(), sqlx::Error> {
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
async fn project_columns_and_index_are_additive_ordered_and_idempotent_in_every_schema()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        for label in ["public", "tenant"] {
            let schema = if label == "public" {
                "public".to_owned()
            } else {
                unique_schema(label)?
            };
            if label != "public" {
                create_older_tables(&pool, &schema).await?;
            } else {
                sqlx::query(
                    "CREATE TABLE public.scarlett_workflow_snapshot \
                     (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, snapshot JSONB NOT NULL, \
                      \"createdAt\" TIMESTAMP NOT NULL, \"updatedAt\" TIMESTAMP NOT NULL); \
                     CREATE TABLE public.scarlett_workflow_runs \
                     (workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, \
                      \"resourceId\" TEXT, \"threadId\" TEXT, status TEXT NOT NULL, \
                      header JSONB NOT NULL, \"lastSeq\" INTEGER NOT NULL, \
                      \"startStateSeq\" INTEGER NOT NULL, \"stateShared\" BOOLEAN NOT NULL, \
                      \"runToken\" TEXT NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, \
                      \"updatedAt\" TIMESTAMP NOT NULL, PRIMARY KEY(workflow_name, run_id))",
                )
                .execute(&pool)
                .await?;
            }
            if label == "public" {
                sqlx::query("INSERT INTO public.scarlett_workflow_runs \
                    (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
                     \"stateShared\", \"runToken\", \"createdAt\", \"updatedAt\") \
                    VALUES ('legacy-flow', 'legacy-run', 'suspended', '{}', 7, 3, false, \
                            'token', NOW(), NOW())")
                    .execute(&pool)
                    .await?;
            }
            let fresh = unique_schema("project_fresh")?;
            initialize_workflow_schema_in(&pool, &fresh).await?;
            initialize_workflow_schema_in(&pool, &schema).await?;
            let first_oid: i64 = sqlx::query_scalar(
                "SELECT c.oid::bigint FROM pg_class c JOIN pg_namespace n ON c.relnamespace = n.oid \
                 WHERE n.nspname = $1 AND c.relname = 'scarlett_workflow_runs_project_idx'",
            )
            .bind(&schema)
            .fetch_one(&pool)
            .await?;
            let columns: Vec<(String, String)> = sqlx::query_as(
                "SELECT table_name, is_nullable FROM information_schema.columns \
                 WHERE table_schema = $1 AND column_name = 'project_id' \
                   AND table_name IN ('scarlett_workflow_snapshot', 'scarlett_workflow_runs') \
                 ORDER BY table_name",
            )
            .bind(&schema)
            .fetch_all(&pool)
            .await?;
            assert_eq!(
                columns,
                vec![
                    ("scarlett_workflow_runs".to_owned(), "YES".to_owned()),
                    ("scarlett_workflow_snapshot".to_owned(), "YES".to_owned()),
                ]
            );
            let index: String = sqlx::query_scalar(
                "SELECT pg_get_indexdef(c.oid) FROM pg_class c JOIN pg_namespace n \
                 ON c.relnamespace = n.oid WHERE n.nspname = $1 \
                   AND c.relname = 'scarlett_workflow_runs_project_idx'",
            )
            .bind(&schema)
            .fetch_one(&pool)
            .await?;
            assert!(index.contains("workflow_name, project_id, run_id"), "{index}");
            let fresh_index: String = sqlx::query_scalar(
                "SELECT pg_get_indexdef(c.oid) FROM pg_class c JOIN pg_namespace n \
                 ON c.relnamespace = n.oid WHERE n.nspname = $1 \
                   AND c.relname = 'scarlett_workflow_runs_project_idx'",
            )
            .bind(&fresh)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                fresh_index.split_once(" USING ").map(|(_, rest)| rest),
                index.split_once(" USING ").map(|(_, rest)| rest)
            );

            initialize_workflow_schema_in(&pool, &schema).await?;
            let second_oid: i64 = sqlx::query_scalar(
                "SELECT c.oid::bigint FROM pg_class c JOIN pg_namespace n ON c.relnamespace = n.oid \
                 WHERE n.nspname = $1 AND c.relname = 'scarlett_workflow_runs_project_idx'",
            )
            .bind(&schema)
            .fetch_one(&pool)
            .await?;
            assert_eq!(first_oid, second_oid);
            let legacy_project: Option<String> = sqlx::query_scalar(&format!(
                "SELECT project_id FROM \"{schema}\".scarlett_workflow_runs \
                 WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"
            ))
            .fetch_optional(&pool)
            .await?
            .flatten();
            assert_eq!(legacy_project, None);
            sqlx::query(&format!("DROP SCHEMA \"{fresh}\" CASCADE"))
                .execute(&pool)
                .await?;
            if label != "public" {
                sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
                    .execute(&pool)
                    .await?;
            }
        }
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn initializes_fresh_schema_and_additively_upgrades_older_rows() -> Result<(), Box<dyn Error>>
{
    let pool = support::pool().await?;
    let fresh = unique_schema("fresh")?;
    let older_data = unique_schema("legacy")?;
    let (first, second) = tokio::join!(
        initialize_workflow_schema_in(&pool, &fresh),
        initialize_workflow_schema_in(&pool, &fresh)
    );
    first?;
    second?;
    create_older_tables(&pool, &older_data).await?;
    initialize_workflow_schema_in(&pool, &older_data).await?;

    let fresh_snapshot_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_snapshot' AND column_name = 'snapshot'",
    )
    .bind(&fresh)
    .fetch_one(&pool)
    .await?;
    assert_eq!(fresh_snapshot_type, "jsonb");
    let events_columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_engine_events' ORDER BY ordinal_position",
    )
    .bind(&fresh)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        events_columns,
        vec![
            "workflow_name",
            "run_id",
            "seq",
            "digest",
            "record",
            "total_bytes"
        ]
    );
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

    let older_snapshot_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_snapshot' AND column_name = 'snapshot'",
    )
    .bind(&older_data)
    .fetch_one(&pool)
    .await?;
    assert_eq!(older_snapshot_type, "text");
    let older_value: String = sqlx::query_scalar(
        &format!("SELECT snapshot FROM \"{older_data}\".scarlett_workflow_snapshot WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"),
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        older_value,
        r#"{"status":"suspended","agentId":"legacy-agent","owner":"legacy-owner"}"#
    );
    let older_running: bool = sqlx::query_scalar(&format!(
        "SELECT (snapshot::jsonb)->>'status' = 'running' FROM \"{older_data}\".scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND (snapshot::jsonb)->>'agentId'=$3 AND (snapshot::jsonb)->>'owner'=$4"
    ))
    .bind("legacy-flow")
    .bind("legacy-run")
    .bind("legacy-agent")
    .bind("legacy-owner")
    .fetch_one(&pool)
    .await?;
    assert!(!older_running);
    let keeps_older_dates: bool = sqlx::query_scalar(&format!(
        "SELECT \"createdAtZ\" IS NULL AND \"updatedAtZ\" IS NULL FROM \"{older_data}\".scarlett_workflow_snapshot WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"
    )).fetch_one(&pool).await?;
    assert!(keeps_older_dates);
    let resource_id_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'scarlett_workflow_snapshot' AND column_name = 'resourceId')",
    )
    .bind(&older_data)
    .fetch_one(&pool)
    .await?;
    assert!(resource_id_exists);
    let run_state: (i32, i32, i32) = sqlx::query_as(
        &format!("SELECT \"stateSeq\", \"statePatchCount\", \"statePatchBytes\" FROM \"{older_data}\".scarlett_workflow_runs WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"),
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_state, (0, 0, 0));
    let entry: (i32, serde_json::Value) = sqlx::query_as(
        &format!("SELECT seq, payload FROM \"{older_data}\".scarlett_workflow_run_entries WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'"),
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(entry, (7, serde_json::json!({"kept": true})));
    sqlx::query(&format!("DROP SCHEMA \"{fresh}\" CASCADE"))
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{older_data}\" CASCADE"))
        .execute(&pool)
        .await?;
    Ok(())
}

async fn state_base_index_def(pool: &PgPool, schema: &str) -> Result<Option<String>, sqlx::Error> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT pg_get_indexdef(i.indexrelid) \
         FROM pg_index i JOIN pg_class c ON i.indexrelid = c.oid \
         JOIN pg_namespace n ON c.relnamespace = n.oid \
         WHERE c.relname = 'scarlett_workflow_run_entries_state_base_idx' \
         AND n.nspname = $1",
    )
    .bind(schema)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().next())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn state_base_index_is_repaired_and_stable_across_boots() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let schema = unique_schema("idxfix")?;
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(&pool)
        .await?;

    // Simulate the older database: the index over the whole payload column.
    sqlx::raw_sql(&format!(
        "CREATE TABLE \"{s}\".scarlett_workflow_run_entries (\
             workflow_name TEXT NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL, \
             kind TEXT NOT NULL, step_id TEXT, payload JSONB, first_seq INTEGER, \
             PRIMARY KEY (workflow_name, run_id, seq));
         CREATE INDEX scarlett_workflow_run_entries_state_base_idx \
             ON \"{s}\".scarlett_workflow_run_entries (payload);",
        s = schema
    ))
    .execute(&pool)
    .await?;

    let wrong = state_base_index_def(&pool, &schema).await?;
    assert!(
        wrong.as_deref().is_some_and(|d| d.contains("(payload)")),
        "expected legacy whole-payload index, got {wrong:?}"
    );

    initialize_workflow_schema_in(&pool, &schema).await?;
    let repaired = state_base_index_def(&pool, &schema)
        .await?
        .expect("state-base index must exist after repair");
    assert!(
        repaired.contains("payload ->> 'workflowName'")
            && repaired.contains("payload ->> 'runId'")
            && repaired.contains("kind = 'state-base'::text"),
        "index was not repaired to the targeted definition: {repaired}"
    );
    assert!(
        !repaired.contains("(payload)"),
        "legacy definition kept: {repaired}"
    );

    let oid: i64 = sqlx::query_scalar(
        "SELECT c.oid::bigint FROM pg_class c JOIN pg_namespace n ON c.relnamespace = n.oid \
         WHERE c.relname = 'scarlett_workflow_run_entries_state_base_idx' AND n.nspname = $1",
    )
    .bind(&schema)
    .fetch_one(&pool)
    .await?;
    initialize_workflow_schema_in(&pool, &schema).await?;
    let oid_after_second_boot: i64 = sqlx::query_scalar(
        "SELECT c.oid::bigint FROM pg_class c JOIN pg_namespace n ON c.relnamespace = n.oid \
         WHERE c.relname = 'scarlett_workflow_run_entries_state_base_idx' AND n.nspname = $1",
    )
    .bind(&schema)
    .fetch_one(&pool)
    .await?;
    assert_eq!(oid, oid_after_second_boot, "second boot rebuilt the index");

    // A unique index over the same columns would reject a run's second entry.
    sqlx::raw_sql(&format!(
        "DROP INDEX \"{schema}\".scarlett_workflow_run_entries_state_base_idx;
         CREATE UNIQUE INDEX scarlett_workflow_run_entries_state_base_idx \
             ON \"{schema}\".scarlett_workflow_run_entries \
             ((payload ->> 'workflowName'), (payload ->> 'runId')) WHERE kind = 'state-base';"
    ))
    .execute(&pool)
    .await?;
    scarlett_runtime::pg::workflow_schema::ensure_state_base_index_in(&pool, &schema).await?;
    assert_eq!(
        state_base_index_def(&pool, &schema).await?.as_deref(),
        Some(repaired.as_str()),
        "a unique index of the same name was kept"
    );

    // A payload larger than 3 kB of incompressible text must insert fine.
    let big: String = sqlx::query_scalar(
        "SELECT string_agg(md5(n::text), '' ORDER BY n) FROM generate_series(1, 400) AS n",
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO \"{s}\".scarlett_workflow_run_entries \
             (workflow_name, run_id, seq, kind, payload) \
         VALUES ('big-flow', 'big-run', 1, 'state-base', $1::jsonb)",
        s = schema
    ))
    .bind(format!(
        r#"{{"workflowName":"big-flow","runId":"big-run","data":"{}"}}"#,
        big
    ))
    .execute(&pool)
    .await?;

    // A fresh schema (never had the older index) gets the right definition.
    let fresh_schema = unique_schema("idxfresh");
    let fresh_schema = fresh_schema?;
    initialize_workflow_schema_in(&pool, &fresh_schema).await?;
    let fresh_def = state_base_index_def(&pool, &fresh_schema)
        .await?
        .expect("fresh schema state-base index");
    assert_eq!(
        fresh_def.split_once(" USING ").map(|(_, rest)| rest),
        repaired.split_once(" USING ").map(|(_, rest)| rest),
        "fresh definition diverges from repaired definition: {fresh_def} vs {repaired}"
    );

    for s in [&schema, &fresh_schema] {
        sqlx::query(&format!("DROP SCHEMA \"{s}\" CASCADE"))
            .execute(&pool)
            .await?;
    }
    Ok(())
}
