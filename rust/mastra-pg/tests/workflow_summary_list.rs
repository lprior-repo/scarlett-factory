use mastra_pg::workflow_summary_list::{
    PerPage, WorkflowRunSummaryFilter, list_workflow_run_summaries,
};
use serde_json::json;
use sqlx::PgPool;
use std::time::{SystemTime, UNIX_EPOCH};

mod support;

async fn fixture_pool() -> Result<(PgPool, String, String), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let schema = format!("mastra_summary_fixture_{suffix}");
    let legacy_schema = format!("mastra_summary_legacy_{suffix}");
    sqlx::query(&format!("CREATE SCHEMA \"{legacy_schema}\""))
        .execute(&pool)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(&pool)
        .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{schema}\".\"mastra_workflow_snapshot\" (
          workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
          snapshot jsonb NOT NULL, \"createdAt\" timestamptz NOT NULL,
          \"createdAtZ\" timestamptz, \"updatedAt\" timestamptz NOT NULL,
          \"updatedAtZ\" timestamptz)"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{schema}\".\"mastra_workflow_runs\" (
          workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
          \"threadId\" text, status text, header jsonb NOT NULL,
          \"createdAt\" timestamptz NOT NULL, \"createdAtZ\" timestamptz,
          \"updatedAt\" timestamptz NOT NULL, \"updatedAtZ\" timestamptz)"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO \"{schema}\".\"mastra_workflow_snapshot\"
          (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\") VALUES
          ('wf', 'v1-old', 'res-a', '{{\"status\":\"success\",\"timestamp\":\"t1\",\"value\":{{\"secret\":true}},\"parentWorkflow\":{{\"workflowId\":\"parent\",\"runId\":\"pr1\",\"context\":{{\"secret\":true}}}},\"context\":{{\"input\":{{\"messageListState\":{{\"memoryInfo\":{{\"threadId\":\"thread-a\"}}}}}}}}}}'::jsonb, '2024-01-01T00:00:00Z', NULL, '2024-01-01T00:01:00Z', NULL),
          ('wf', 'v1-new', 'res-b', '{{\"status\":\"running\",\"timestamp\":null,\"parentWorkflow\":{{\"workflowId\":\"\",\"runId\":\"pr2\"}},\"context\":{{\"input\":{{\"messageListState\":{{\"memoryInfo\":{{\"threadId\":\"thread-b\"}}}}}}}}}}'::jsonb, '2024-01-04T00:00:00Z', '2024-01-04T00:00:00Z', '2024-01-04T00:01:00Z', NULL)"
    )).execute(&pool).await?;
    sqlx::query(&format!(
        "INSERT INTO \"{schema}\".\"mastra_workflow_runs\"
          (workflow_name, run_id, \"resourceId\", \"threadId\", status, header, \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\") VALUES
          ('wf', 'v2-old', 'res-a', 'thread-a', 'success', '{{\"status\":\"success\",\"timestamp\":\"t3\",\"value\":{{\"secret\":true}},\"parentWorkflow\":{{\"workflowId\":\"p2\",\"runId\":\"pr3\",\"context\":{{\"secret\":true}}}}}}'::jsonb, '2024-01-02T00:00:00Z', NULL, '2024-01-02T00:01:00Z', NULL),
          ('wf', 'v2-new', 'res-c', 'thread-c', 'failed', '{{\"status\":\"failed\",\"timestamp\":\"t4\",\"parentWorkflow\":{{\"workflowId\":\"p4\",\"runId\":\"pr4\"}}}}'::jsonb, '2024-01-03T00:00:00Z', NULL, '2024-01-03T00:01:00Z', NULL)"
    )).execute(&pool).await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{legacy_schema}\".\"mastra_workflow_snapshot\" (
          workflow_name text NOT NULL, run_id text NOT NULL, snapshot text NOT NULL,
          \"createdAt\" timestamptz NOT NULL, \"updatedAt\" timestamptz NOT NULL)"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{legacy_schema}\".\"mastra_workflow_runs\" (
          workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
          \"threadId\" text, status text, header jsonb NOT NULL,
          \"createdAt\" timestamptz NOT NULL, \"createdAtZ\" timestamptz,
          \"updatedAt\" timestamptz NOT NULL, \"updatedAtZ\" timestamptz)"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO \"{legacy_schema}\".\"mastra_workflow_snapshot\"
          (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") VALUES
          ('old', 'legacy', '{{\"status\":\"done\",\"timestamp\":\"legacy-time\",\"value\":{{\"private\":true}}}}',
           '2023-01-01T00:00:00Z', '2023-01-01T00:01:00Z')"
    )).execute(&pool).await?;
    Ok((pool, schema, legacy_schema))
}

fn filter(schema: &str) -> WorkflowRunSummaryFilter<'_> {
    WorkflowRunSummaryFilter {
        schema,
        workflow_name: None,
        from_date: None,
        to_date: None,
        per_page: None,
        page: None,
        resource_id: None,
        thread_id: None,
        status: None,
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn lists_summary_projection_across_v1_v2_with_filters_and_pagination()
-> Result<(), Box<dyn std::error::Error>> {
    let (pool, schema, legacy_schema) = fixture_pool().await?;
    let all = list_workflow_run_summaries(&pool, filter(&schema)).await?;
    assert_eq!(all.total, 4);
    assert_eq!(
        all.runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        ["v1-new", "v2-new", "v2-old", "v1-old"]
    );
    assert_eq!(
        all.runs[3].snapshot,
        json!({
            "status": "success", "timestamp": "t1",
            "parentWorkflow": {"workflowId": "parent", "runId": "pr1"}
        })
    );
    assert_eq!(all.runs[3].resource_id.as_deref(), Some("res-a"));
    assert_eq!(all.runs[3].created_at, "2024-01-01T00:00:00.000Z");
    assert_eq!(all.runs[0].snapshot, json!({"status": "running"}));
    assert_eq!(
        all.runs[2].snapshot,
        json!({
            "status": "success", "timestamp": "t3",
            "parentWorkflow": {"workflowId": "p2", "runId": "pr3"}
        })
    );
    assert_eq!(all.runs[0].updated_at, "2024-01-04T00:01:00.000Z");
    assert_eq!(
        all.runs
            .iter()
            .map(|run| run.storage_version)
            .collect::<Vec<_>>(),
        [None, Some(2), Some(2), None]
    );
    let mut date_window = filter(&schema);
    date_window.from_date = Some("2024-01-02T00:00:00Z");
    date_window.to_date = Some("2024-01-03T00:00:00Z");
    date_window.per_page = Some(PerPage::All);
    date_window.page = Some(4);
    let date_window = list_workflow_run_summaries(&pool, date_window).await?;
    assert_eq!(
        date_window
            .runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        ["v2-new", "v2-old"]
    );
    assert_eq!(date_window.total, 2);

    let mut filtered = filter(&schema);
    filtered.status = Some("success");
    filtered.resource_id = Some("res-a");
    filtered.thread_id = Some("thread-a");
    let selected = list_workflow_run_summaries(&pool, filtered).await?;
    assert_eq!(
        selected
            .runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        ["v2-old", "v1-old"]
    );
    assert_eq!(selected.total, 2);

    let mut first = filter(&schema);
    first.per_page = Some(PerPage::Count(2));
    first.page = Some(0);
    let first = list_workflow_run_summaries(&pool, first).await?;
    assert_eq!(first.runs.len(), 2);
    assert_eq!(first.total, 4);

    let mut partial = filter(&schema);
    partial.per_page = Some(PerPage::Count(3));
    partial.page = Some(1);
    let partial = list_workflow_run_summaries(&pool, partial).await?;
    assert_eq!(
        partial
            .runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        ["v1-old"]
    );
    assert_eq!(partial.total, 4);

    let mut empty = filter(&schema);
    empty.per_page = Some(PerPage::Count(2));
    empty.page = Some(4);
    let empty = list_workflow_run_summaries(&pool, empty).await?;
    assert!(empty.runs.is_empty());
    assert_eq!(empty.total, 4);
    let mut legacy_filter = filter(&legacy_schema);
    legacy_filter.status = Some("done");
    legacy_filter.resource_id = Some("ignored-without-v1-column");
    legacy_filter.thread_id = Some("ignored-for-text-snapshot");
    let legacy = list_workflow_run_summaries(&pool, legacy_filter).await?;
    assert_eq!(legacy.total, 1);
    assert_eq!(legacy.runs[0].run_id, "legacy");
    assert_eq!(
        legacy.runs[0].snapshot,
        json!({"status": "done", "timestamp": "legacy-time"})
    );
    assert_eq!(legacy.runs[0].resource_id, None);
    assert_eq!(legacy.runs[0].created_at, "2023-01-01T00:00:00.000Z");
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{legacy_schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}
