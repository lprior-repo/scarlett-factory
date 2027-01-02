use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::runs::StoredRuns;
use super::test_db::{database, scope, store};
use super::{FabroError, InsightsStore, RunRecords, Scope, UsageWindow};

const RUN_RECORDS: &str = include_str!("../../../../../../migrations/0100-api-runs.sql");

pub(super) async fn install_api_runs(pool: &PgPool) {
    sqlx::raw_sql(RUN_RECORDS).execute(pool).await.unwrap();
    sqlx::raw_sql(
        "ALTER TABLE flow.step ADD COLUMN IF NOT EXISTS started_at timestamptz;
         ALTER TABLE flow.step ADD COLUMN IF NOT EXISTS finished_at timestamptz;",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn with_run_records() -> PgPool {
    let pool = database().await;
    scarlett_runtime::flow::owner::install(&pool).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO flow.graph (digest, source, body) VALUES (decode(repeat('ab', 32), 'hex'), 'source', 'body');
         INSERT INTO flow.shard (shard, slot, engine_version) VALUES (900, 0, 990);",
    )
    .execute(&pool)
    .await
    .unwrap();
    install_api_runs(&pool).await;
    pool
}

pub(super) async fn add_run(
    pool: &PgPool,
    project: &Scope,
    workflow: &str,
    status: &str,
    created_at: &str,
    seconds: Option<i32>,
) -> Uuid {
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
    run
}

pub(super) async fn add_step(
    pool: &PgPool,
    project: &Scope,
    run: Uuid,
    firing: i64,
    attempt: i32,
    node: &str,
    state: &str,
) {
    let job = scarlett_runtime::flow::steps::Job {
        kind: "model".into(),
        node: node.into(),
        config: json!({}),
        inputs: vec![],
        generation: 0,
        scope: 0,
        workspace: None,
    };
    let body =
        scarlett_runtime::flow::store::codec::pack(&serde_json::to_string(&job).unwrap()).unwrap();
    add_step_kind(
        pool, project, run, firing, attempt, node, "model", state, None, None,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn add_step_kind(
    pool: &PgPool,
    project: &Scope,
    run: Uuid,
    firing: i64,
    attempt: i32,
    node: &str,
    kind: &str,
    state: &str,
    started_at: Option<&str>,
    finished_at: Option<&str>,
) {
    let job = scarlett_runtime::flow::steps::Job {
        kind: kind.into(),
        node: node.into(),
        config: json!({}),
        inputs: vec![],
        generation: 0,
        scope: 0,
        workspace: None,
    };
    let body =
        scarlett_runtime::flow::store::codec::pack(&serde_json::to_string(&job).unwrap()).unwrap();
    let inserted = sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state, started_at, finished_at)
         SELECT $1, 0, $2, $3, 900, 'model', 'check_first', $4, $5, $7::timestamptz, $8::timestamptz
         WHERE EXISTS (SELECT 1 FROM flow.run WHERE run_id = $1 AND project_id = $6)",
    )
    .bind(run)
    .bind(firing)
    .bind(attempt)
    .bind(body)
    .bind(state)
    .bind(project.project_id.to_string())
    .bind(started_at)
    .bind(finished_at)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(inserted.rows_affected(), 1);
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn add_receipt(
    pool: &PgPool,
    run: Uuid,
    firing: i64,
    attempt: i32,
    provider: Option<&str>,
    model: Option<&str>,
    tokens: Option<(i64, i64, i64, i64, i64, i64)>,
    started_at: Option<&str>,
    seconds: Option<i32>,
    cost: Option<i64>,
) {
    sqlx::query(
        "INSERT INTO flow.model_receipt (
             run_id, execution, firing, attempt, provider, model,
             input_tokens, output_tokens, cached_input_tokens, cache_write_tokens,
             long_cache_write_tokens, reasoning_tokens, started_at, finished_at, cost_microusd)
         VALUES ($1, 0, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12::timestamptz,
                 CASE WHEN $13::float8 IS NULL OR $12::timestamptz IS NULL THEN NULL
                      ELSE $12::timestamptz + make_interval(secs => $13) END, $14)
         ON CONFLICT (run_id, execution, firing, attempt) DO NOTHING",
    )
    .bind(run)
    .bind(firing)
    .bind(attempt)
    .bind(provider)
    .bind(model)
    .bind(tokens.map(|tokens| tokens.0))
    .bind(tokens.map(|tokens| tokens.1))
    .bind(tokens.map(|tokens| tokens.2))
    .bind(tokens.map(|tokens| tokens.3))
    .bind(tokens.map(|tokens| tokens.4))
    .bind(tokens.map(|tokens| tokens.5))
    .bind(started_at)
    .bind(seconds.map(f64::from))
    .bind(cost)
    .execute(pool)
    .await
    .unwrap();
}

fn window(start: Option<&str>, end: Option<&str>) -> UsageWindow {
    UsageWindow {
        start: start.map(|value| value.parse().unwrap()),
        end: end.map(|value| value.parse().unwrap()),
    }
}

#[tokio::test]
async fn usage_sums_retries_without_replay_duplicates_and_hides_foreign_projects() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    for attempt in 0..2 {
        add_step(&pool, &project, run, 1, attempt, "propose", "done").await;
        add_receipt(
            &pool,
            run,
            1,
            attempt,
            Some("embedded"),
            Some("model-a"),
            Some((8, 5, 3, 0, 0, 2)),
            Some("2026-12-01T00:00:00Z"),
            Some(2 + i32::from(attempt)),
            Some(10),
        )
        .await;
    }
    add_receipt(
        &pool,
        run,
        1,
        1,
        Some("embedded"),
        Some("model-a"),
        Some((100, 100, 0, 0, 0, 0)),
        Some("2026-12-01T00:00:00Z"),
        Some(100),
        Some(1000),
    )
    .await;
    add_step(&pool, &project, run, 2, 0, "legacy", "done").await;
    let foreign_run = add_run(
        &pool,
        &scope(2),
        "secret",
        "success",
        "2026-12-01T00:00:00Z",
        Some(1),
    )
    .await;
    add_step(&pool, &scope(2), foreign_run, 1, 0, "secret", "done").await;
    add_receipt(
        &pool,
        foreign_run,
        1,
        0,
        Some("embedded"),
        Some("secret"),
        Some((1000, 1000, 0, 0, 0, 0)),
        Some("2026-12-01T00:00:00Z"),
        Some(1),
        Some(1000),
    )
    .await;
    let usage = records
        .run_usage(project.clone(), run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        usage["totals"]["usage"]["tokens"],
        json!({
            "input": 16, "output": 10, "reasoning": 4, "cache_read": 6,
            "cache_write": 0, "long_cache_write": 0
        })
    );
    assert_eq!(usage["totals"]["usage"]["cost"]["usd_micros"], 20);
    assert_eq!(usage["stages"].as_array().unwrap().len(), 2);
    assert_eq!(usage["stages"][1]["stage"]["id"], "propose");
    assert_eq!(usage["stages"][1]["timing"]["wall_time_ms"], 5000);
    assert_eq!(usage["totals"]["timing"]["wall_time_ms"], 60_000);
    assert_eq!(usage["stages"][0]["stage"]["id"], "legacy");
    assert_eq!(usage["stages"][0]["started_at"], Value::Null);
    assert!(
        records
            .run_usage(project, foreign_run)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn aggregate_usage_uses_completed_runs_and_window_edges() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    for (day, status) in [(1, "success"), (2, "success"), (3, "running")] {
        let run = add_run(
            &pool,
            &project,
            "build",
            status,
            &format!("2026-12-{day:02}T00:00:00Z"),
            (status == "success").then_some(60),
        )
        .await;
        add_step(&pool, &project, run, 1, 0, "propose", "done").await;
        add_receipt(
            &pool,
            run,
            1,
            0,
            Some("embedded"),
            Some("model-a"),
            Some((i64::from(day), 0, 0, 0, 0, 0)),
            Some("2026-12-01T00:00:00Z"),
            Some(1),
            None,
        )
        .await;
    }
    let usage = records
        .aggregate_usage(
            project.clone(),
            window(Some("2026-12-02T00:00:00Z"), Some("2026-12-03T00:00:00Z")),
        )
        .await
        .unwrap();
    assert_eq!(usage["totals"]["runs"], 1);
    assert_eq!(usage["totals"]["usage"]["tokens"]["input"], 2);
    assert!(usage["totals"]["usage"].get("cost").is_none());
    let all = records
        .aggregate_usage(project, UsageWindow::default())
        .await
        .unwrap();
    assert_eq!(all["totals"]["runs"], 2);
    assert_eq!(all["totals"]["usage"]["tokens"]["input"], 3);
}

#[tokio::test]
async fn unknown_receipt_counters_do_not_look_like_zero() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    for (execution, node) in [(1, "known"), (2, "unknown")] {
        add_step(&pool, &project, run, execution, 0, node, "done").await;
    }
    add_receipt(
        &pool,
        run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        Some((8, 5, 3, 0, 0, 2)),
        Some("2026-12-01T00:00:00Z"),
        Some(2),
        Some(20),
    )
    .await;
    add_receipt(
        &pool,
        run,
        2,
        0,
        None,
        None,
        None,
        Some("2026-12-01T00:00:01Z"),
        Some(2),
        None,
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["stages"][0]["usage"]["tokens"]["input"], 8);
    assert_eq!(usage["stages"][1]["usage"]["tokens"]["input"], Value::Null);
    assert_eq!(usage["totals"]["usage"]["tokens"]["input"], Value::Null);
    assert!(usage["totals"]["usage"].get("cost").is_none());
}

#[tokio::test]
async fn known_cost_does_not_require_token_counts() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step(&pool, &project, run, 1, 0, "propose", "done").await;
    add_receipt(
        &pool,
        run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        None,
        Some("2026-12-01T00:00:00Z"),
        Some(2),
        Some(9),
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["totals"]["usage"]["tokens"]["input"], Value::Null);
    assert_eq!(usage["totals"]["usage"]["cost"]["usd_micros"], 9);
}

#[tokio::test]
async fn cache_write_tokens_are_stored_and_reported_separately() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step(&pool, &project, run, 1, 0, "propose", "done").await;
    add_receipt(
        &pool,
        run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        Some((11, 5, 5, 7, 2, 2)),
        Some("2026-12-01T00:00:00Z"),
        Some(2),
        Some(13),
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(
        usage["totals"]["usage"]["tokens"],
        json!({
            "input": 11,
            "output": 5,
            "reasoning": 2,
            "cache_read": 5,
            "cache_write": 7,
            "long_cache_write": 2
        })
    );
}

#[tokio::test]
async fn cancelled_call_without_an_end_counts_no_inference_time() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "cancelled",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step(&pool, &project, run, 1, 0, "propose", "dropped").await;
    add_receipt(
        &pool,
        run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        Some((8, 5, 3, 0, 0, 2)),
        Some("2026-12-01T00:00:00Z"),
        None,
        Some(20),
    )
    .await;
    let first = records
        .run_usage(project.clone(), run)
        .await
        .unwrap()
        .unwrap();
    let second = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(first, second);
    assert_eq!(first["totals"]["timing"]["inference_time_ms"], 0);
    assert_eq!(first["totals"]["timing"]["active_time_ms"], 0);
}

#[tokio::test]
async fn run_wall_time_is_not_the_sum_of_parallel_stages() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    for (execution, node, started) in [
        (1, "first", "2026-12-01T00:00:10Z"),
        (2, "second", "2026-12-01T00:00:20Z"),
    ] {
        add_step(&pool, &project, run, execution, 0, node, "done").await;
        add_receipt(
            &pool,
            run,
            execution,
            0,
            Some("embedded"),
            Some("model-a"),
            Some((1, 1, 0, 0, 0, 0)),
            Some(started),
            Some(40),
            None,
        )
        .await;
    }
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["totals"]["timing"]["wall_time_ms"], 60_000);
    assert_eq!(usage["totals"]["timing"]["inference_time_ms"], 80_000);
    assert_eq!(usage["totals"]["timing"]["tool_time_ms"], 0);
    assert_eq!(usage["totals"]["timing"]["active_time_ms"], 80_000);
}

#[tokio::test]
async fn tool_steps_report_their_own_elapsed_time() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step_kind(
        &pool,
        &project,
        run,
        1,
        0,
        "sandbox",
        "process",
        "done",
        Some("2026-12-01T00:00:00Z"),
        Some("2026-12-01T00:00:07Z"),
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["stages"][0]["timing"]["wall_time_ms"], 7000);
    assert_eq!(usage["stages"][0]["timing"]["tool_time_ms"], 7000);
    assert_eq!(usage["stages"][0]["timing"]["inference_time_ms"], 0);
    assert_eq!(usage["stages"][0]["timing"]["active_time_ms"], 7000);
    assert_eq!(usage["totals"]["timing"]["wall_time_ms"], 60_000);
    assert_eq!(usage["totals"]["timing"]["tool_time_ms"], 7000);
    assert_eq!(usage["totals"]["timing"]["inference_time_ms"], 0);
    assert_eq!(usage["totals"]["timing"]["active_time_ms"], 7000);
}

#[tokio::test]
async fn a_tool_step_without_recorded_times_counts_zero() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step_kind(
        &pool, &project, run, 1, 0, "sandbox", "process", "done", None, None,
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["stages"][0]["timing"]["wall_time_ms"], 0);
    assert_eq!(usage["stages"][0]["timing"]["tool_time_ms"], 0);
    assert_eq!(usage["stages"][0]["timing"]["active_time_ms"], 0);
    assert_eq!(usage["totals"]["timing"]["inference_time_ms"], 0);
    assert_eq!(usage["totals"]["timing"]["active_time_ms"], 0);
}

#[tokio::test]
async fn a_model_step_without_a_receipt_counts_no_inference_time() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step_kind(
        &pool,
        &project,
        run,
        1,
        0,
        "propose",
        "model",
        "done",
        Some("2026-12-01T00:00:00Z"),
        Some("2026-12-01T00:00:05Z"),
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["stages"][0]["timing"]["wall_time_ms"], 5000);
    assert_eq!(usage["stages"][0]["timing"]["inference_time_ms"], 0);
    assert_eq!(usage["stages"][0]["timing"]["tool_time_ms"], 0);
    assert_eq!(usage["stages"][0]["timing"]["active_time_ms"], 0);
    assert_eq!(usage["totals"]["timing"]["inference_time_ms"], 0);
}

#[tokio::test]
async fn a_running_stage_clamps_active_time_to_its_wall_time() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "running",
        "2026-12-01T00:00:00Z",
        None,
    )
    .await;
    add_step_kind(
        &pool, &project, run, 1, 0, "propose", "model", "running", None, None,
    )
    .await;
    add_receipt(
        &pool,
        run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        Some((1, 1, 0, 0, 0, 0)),
        None,
        None,
        None,
    )
    .await;
    sqlx::query(
        "UPDATE flow.step SET started_at = now() - make_interval(secs => 10)
         WHERE run_id = $1 AND execution = 1",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE flow.model_receipt SET started_at = now() - make_interval(secs => 40)
         WHERE run_id = $1 AND execution = 1",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    let timing = &usage["stages"][0]["timing"];
    let wall = timing["wall_time_ms"].as_i64().unwrap();
    let inference = timing["inference_time_ms"].as_i64().unwrap();
    assert!((9_000..=11_000).contains(&wall), "{timing}");
    assert!((39_000..=41_000).contains(&inference), "{timing}");
    assert_eq!(timing["active_time_ms"], wall);
    let totals = &usage["totals"]["timing"];
    assert_eq!(totals["active_time_ms"], timing["inference_time_ms"]);
    assert!(
        totals["active_time_ms"].as_i64().unwrap() > wall,
        "{totals}"
    );
}

#[tokio::test]
async fn a_terminal_stage_reports_its_recorded_times_without_clamping() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step_kind(
        &pool,
        &project,
        run,
        1,
        0,
        "propose",
        "model",
        "done",
        Some("2026-12-01T00:00:00Z"),
        Some("2026-12-01T00:00:10Z"),
    )
    .await;
    add_receipt(
        &pool,
        run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        Some((1, 1, 0, 0, 0, 0)),
        Some("2026-12-01T00:00:00Z"),
        Some(40),
        None,
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    assert_eq!(usage["stages"][0]["timing"]["wall_time_ms"], 10_000);
    assert_eq!(usage["stages"][0]["timing"]["inference_time_ms"], 40_000);
    assert_eq!(usage["stages"][0]["timing"]["active_time_ms"], 40_000);
    assert_eq!(usage["totals"]["timing"]["active_time_ms"], 40_000);
}

#[tokio::test]
async fn a_running_step_contributes_a_live_estimate() {
    let pool = with_run_records().await;
    let project = scope(1);
    let records = StoredRuns(pool.clone());
    let run = add_run(
        &pool,
        &project,
        "build",
        "running",
        "2026-12-01T00:00:00Z",
        None,
    )
    .await;
    add_step_kind(
        &pool,
        &project,
        run,
        1,
        0,
        "sandbox",
        "process",
        "running",
        Some("2020-01-01T00:00:00Z"),
        None,
    )
    .await;
    add_step_kind(
        &pool, &project, run, 2, 0, "waiting", "model", "queued", None, None,
    )
    .await;
    let usage = records.run_usage(project, run).await.unwrap().unwrap();
    let running = &usage["stages"][0];
    assert_eq!(running["stage"]["id"], "sandbox");
    assert!(running["timing"]["wall_time_ms"].as_i64().unwrap() > 0);
    assert_eq!(
        running["timing"]["tool_time_ms"],
        running["timing"]["wall_time_ms"]
    );
    let queued = &usage["stages"][1];
    assert_eq!(queued["stage"]["id"], "waiting");
    assert_eq!(queued["timing"]["wall_time_ms"], 0);
    assert_eq!(queued["timing"]["active_time_ms"], 0);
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
