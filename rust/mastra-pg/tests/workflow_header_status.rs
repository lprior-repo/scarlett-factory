use std::{error::Error, time::SystemTime};

use mastra_pg::workflow_header_status::{load_workflow_run_header, load_workflow_run_status};
use serde_json::json;
use sqlx::PgPool;

mod support;

const RUNS_TABLE: &str = "\"public\".\"mastra_workflow_runs\"";
const SNAPSHOT_TABLE: &str = "\"public\".\"mastra_workflow_snapshot\"";

async fn insert_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    status: &str,
    resource_id: Option<&str>,
    state_bytes: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "INSERT INTO {RUNS_TABLE} \
         (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
          \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
          \"stateBytes\", \"runToken\", \"createdAt\", \"updatedAt\", \"resourceId\") \
         VALUES ($1, $2, $3, $4, 7, 2, false, 5, 3, 11, $5, 'token', now(), now(), $6)"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(status)
    .bind(json!({"workflowName": workflow_name, "runId": run_id}))
    .bind(state_bytes)
    .bind(resource_id)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn insert_snapshot(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    snapshot: &str,
) -> Result<(), sqlx::Error> {
    let snapshot_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'mastra_workflow_snapshot' \
           AND column_name = 'snapshot'",
    )
    .fetch_one(pool)
    .await?;
    let snapshot_parameter = if snapshot_type == "jsonb" {
        "$3::jsonb"
    } else {
        "$3::text"
    };
    sqlx::query(&format!(
        "INSERT INTO {SNAPSHOT_TABLE} \
         (\"workflow_name\", \"run_id\", snapshot, \"createdAt\", \"updatedAt\") \
         VALUES ($1, $2, {snapshot_parameter}, now(), now())"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(snapshot)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn remove_fixtures(pool: &PgPool, prefix: &str) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "DELETE FROM {RUNS_TABLE} WHERE workflow_name LIKE $1"
    ))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await?;
    sqlx::query(&format!(
        "DELETE FROM {SNAPSHOT_TABLE} WHERE \"workflow_name\" LIKE $1"
    ))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn reads_composite_run_headers_and_v1_v2_statuses() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let suffix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let prefix = format!(
        "workflow_header_status_test_{}_{}",
        std::process::id(),
        suffix
    );
    let result: Result<(), Box<dyn Error>> = async {
        let shared_run_id = "same-run-id";
        let workflow_v2 = format!("{prefix}_v2");
        let workflow_other = format!("{prefix}_other");
        let workflow_v1 = format!("{prefix}_v1");
        let workflow_null = format!("{prefix}_null");
        insert_run(&pool, &workflow_v2, shared_run_id, "v2-status", None, None).await?;
        insert_run(
            &pool,
            &workflow_other,
            shared_run_id,
            "other-status",
            Some("resource"),
            Some(19),
        )
        .await?;
        insert_snapshot(
            &pool,
            &workflow_v2,
            shared_run_id,
            r#"{"status":"legacy-status"}"#,
        )
        .await?;
        insert_snapshot(&pool, &workflow_v1, "v1-run", r#"{"status":"legacy-only"}"#).await?;
        insert_snapshot(&pool, &workflow_null, "null-run", r#"{"status":null}"#).await?;

        assert_eq!(
            load_workflow_run_status(&pool, &workflow_v2, shared_run_id).await?,
            Some("v2-status".to_owned()),
        );
        assert_eq!(
            load_workflow_run_status(&pool, &workflow_other, shared_run_id).await?,
            Some("other-status".to_owned()),
        );
        assert_eq!(
            load_workflow_run_status(&pool, &workflow_v1, "v1-run").await?,
            Some("legacy-only".to_owned()),
        );
        assert_eq!(
            load_workflow_run_status(&pool, &workflow_null, "null-run").await?,
            None,
        );
        assert_eq!(
            load_workflow_run_status(&pool, &format!("{prefix}_missing"), shared_run_id).await?,
            None,
        );
        assert_eq!(
            load_workflow_run_header(&pool, &format!("{prefix}_missing"), shared_run_id).await?,
            None,
        );
        assert_eq!(
            load_workflow_run_header(&pool, &workflow_v2, shared_run_id).await?,
            Some(json!({
                "header": {"workflowName": workflow_v2, "runId": shared_run_id},
                "lastSeq": 7,
                "startStateSeq": 2,
                "runToken": "token",
                "stateSeq": 5,
                "statePatchCount": 3,
                "statePatchBytes": 11,
                "stateBytes": null
            })),
        );
        assert_eq!(
            load_workflow_run_header(&pool, &workflow_other, shared_run_id).await?,
            Some(json!({
                "header": {"workflowName": workflow_other, "runId": shared_run_id},
                "lastSeq": 7,
                "startStateSeq": 2,
                "runToken": "token",
                "stateSeq": 5,
                "statePatchCount": 3,
                "statePatchBytes": 11,
                "stateBytes": 19,
                "resourceId": "resource"
            })),
        );
        Ok(())
    }
    .await;
    let cleanup = remove_fixtures(&pool, &prefix).await;
    pool.close().await;
    cleanup?;
    result
}
