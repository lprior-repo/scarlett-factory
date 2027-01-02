use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::test_db::{database, scope, store};
use super::{FabroError, InsightsStore, Scope};

const RUN_RECORDS: &str = include_str!("../../../../../../migrations/0100-api-runs.sql");

async fn with_run_records() -> PgPool {
    let pool = database().await;
    scarlett_runtime::flow::owner::install(&pool).await.unwrap();
    sqlx::raw_sql(RUN_RECORDS).execute(&pool).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO flow.graph (digest, source, body) VALUES (decode(repeat('ab', 32), 'hex'), 'source', 'body');
         INSERT INTO flow.shard (shard, slot, engine_version) VALUES (900, 0, 990);",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool
}

async fn add_run(
    pool: &PgPool,
    project: &Scope,
    workflow: &str,
    status: &str,
    created_at: &str,
    seconds: Option<i32>,
) {
    let run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version,
                               status, created_at, finished_at)
         VALUES ($1, 900, $2, $1::text, decode(repeat('ab', 32), 'hex'), 990, $3, $4::timestamptz,
                 $4::timestamptz + make_interval(secs => $5))",
    )
    .bind(run)
    .bind(project.project_id.to_string())
    .bind(status)
    .bind(created_at)
    .bind(seconds.map(f64::from))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title, created_at, workflow)
         VALUES ($1, $2, $3, decode(repeat('ab', 32), 'hex'), 'title', $4::timestamptz, $5)",
    )
    .bind(&project.org_id)
    .bind(project.project_id.to_string())
    .bind(run)
    .bind(created_at)
    .bind(workflow)
    .execute(pool)
    .await
    .unwrap();
}

async fn rows(pool: &PgPool, project: &Scope, sql: &str) -> Value {
    match store(pool).execute(project, sql).await {
        Ok(result) => json!(result.rows),
        Err(error) => panic!("{sql}: {error}"),
    }
}

#[tokio::test]
async fn upstream_saved_queries_answer_from_stored_runs() {
    let pool = with_run_records().await;
    let project = scope(1);
    add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_run(
        &pool,
        &project,
        "build",
        "failed",
        "2026-12-01T12:00:00Z",
        Some(120),
    )
    .await;
    add_run(
        &pool,
        &project,
        "deploy",
        "running",
        "2026-12-02T00:00:00Z",
        None,
    )
    .await;
    add_run(
        &pool,
        &scope(2),
        "secret",
        "failed",
        "2026-12-03T00:00:00Z",
        Some(9),
    )
    .await;
    for (sql, expected) in [
        (
            "SELECT workflow_name, AVG(duration_seconds) AS avg_duration FROM runs GROUP BY workflow_name ORDER BY avg_duration DESC LIMIT 20",
            json!([["deploy", null], ["build", 90.0]]),
        ),
        (
            "SELECT date_trunc('day', created_at) AS day, COUNT(*) FILTER (WHERE status = 'failed') AS failures FROM runs GROUP BY 1 ORDER BY 1 DESC",
            json!([
                ["2026-12-02T00:00:00.000000Z", 0],
                ["2026-12-01T00:00:00.000000Z", 1]
            ]),
        ),
        (
            "SELECT workflow_name, COUNT(*) as runs FROM runs GROUP BY workflow_name ORDER BY runs DESC",
            json!([["build", 2], ["deploy", 1]]),
        ),
        (
            "SELECT status, count(*) FROM runs GROUP BY status ORDER BY status",
            json!([["failed", 1], ["running", 1], ["succeeded", 1]]),
        ),
    ] {
        assert_eq!(rows(&pool, &project, sql).await, expected, "{sql}");
    }
    let failed = store(&pool)
        .execute(
            &project,
            "SELECT * FROM runs WHERE status='failed' LIMIT 100",
        )
        .await
        .unwrap();
    assert_eq!(failed.row_count, 1);
    assert_eq!(failed.columns.len(), 8);
    assert_eq!(failed.rows[0][1], json!("build"));
    assert_eq!(
        rows(&pool, &scope(2), "SELECT workflow_name FROM runs").await,
        json!([["secret"]])
    );
}

#[tokio::test]
async fn a_project_of_another_organisation_shares_no_runs() {
    let pool = with_run_records().await;
    let other = Scope {
        org_id: "other".into(),
        ..scope(1)
    };
    add_run(
        &pool,
        &scope(1),
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(1),
    )
    .await;
    assert_eq!(rows(&pool, &other, "SELECT id FROM runs").await, json!([]));
}

#[tokio::test]
async fn missing_run_records_are_reported() {
    let pool = database().await;
    let error = store(&pool)
        .execute(&scope(1), "SELECT id FROM runs")
        .await
        .unwrap_err();
    assert!(matches!(error, FabroError::Unavailable(_)), "{error:?}");
}
