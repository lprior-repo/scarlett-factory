use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::atomic::{AtomicU64, Ordering};

use scarlett_runtime::pg::workflow_step_reads::{load_workflow_run_step, load_workflow_run_steps};

#[path = "support/mod.rs"]
mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

async fn seed_run(pool: &PgPool, run_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_workflow_runs
          (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq",
           "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
           "stateBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
          VALUES ($1, $2, 'resource-step-read', NULL, 'running',
            '{"status":"running","workflowName":"steps"}'::jsonb,
            7, 0, false, 0, 0, 0, NULL, 'step-read-token', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind("step-read-flow")
    .bind(run_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_workflow_run_entries
          (workflow_name, run_id, seq, kind, step_id, payload, first_seq)
          VALUES
            ($1, $2, 1, 'step', 'alpha', '{"value":1}'::jsonb, NULL),
            ($1, $2, 2, 'step', 'beta', '{"value":2}'::jsonb, NULL),
            ($1, $2, 3, 'step-patch', 'alpha',
              '[{"op":"set","path":["value"],"value":3}]'::jsonb, NULL),
            ($1, $2, 4, 'step', 'alpha', '{"value":4}'::jsonb, 1),
            ($1, $2, 5, 'step-patch', 'alpha',
              '[{"op":"set","path":["value"],"value":5}]'::jsonb, NULL),
            ($1, $2, 6, 'step', 'sql-null', NULL, NULL),
            ($1, $2, 7, 'step', 'json-null', 'null'::jsonb, NULL)"#,
    )
    .bind("step-read-flow")
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn delete_run(pool: &PgPool, run_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2")
        .bind("step-read-flow")
        .bind(run_id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind("step-read-flow")
        .bind(run_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn step_reads_preserve_order_reset_cutoff_and_guards()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let run_id = format!(
        "step-read-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    seed_run(&pool, &run_id).await?;

    let result = verify_reads(&pool, &run_id).await;
    let cleanup = delete_run(&pool, &run_id).await;
    pool.close().await;
    result?;
    cleanup?;
    Ok(())
}

async fn verify_reads(pool: &PgPool, run_id: &str) -> Result<(), Box<dyn std::error::Error>> {
    let ids = vec![
        "alpha".to_owned(),
        "alpha".to_owned(),
        "beta".to_owned(),
        "missing".to_owned(),
        "sql-null".to_owned(),
        "json-null".to_owned(),
    ];
    let historical = load_workflow_run_steps(
        pool,
        "step-read-flow",
        run_id,
        &ids,
        Some(3),
        Some(7),
        Some("step-read-token"),
    )
    .await?;
    assert_eq!(
        historical,
        Some(json!({"alpha":{"value":3},"beta":{"value":2}}))
    );

    let latest = load_workflow_run_steps(
        pool,
        "step-read-flow",
        run_id,
        &ids,
        None,
        Some(7),
        Some("step-read-token"),
    )
    .await?;
    assert_eq!(
        latest,
        Some(json!({"alpha":{"value":5},"beta":{"value":2},"json-null":null}))
    );
    let latest_keys: Vec<&str> = latest
        .as_ref()
        .and_then(Value::as_object)
        .map(|steps| steps.keys().map(String::as_str).collect())
        .ok_or("missing steps object")?;
    assert_eq!(latest_keys, ["alpha", "beta", "json-null"]);

    assert_eq!(
        load_workflow_run_steps(
            pool,
            "step-read-flow",
            run_id,
            &ids,
            None,
            Some(6),
            Some("step-read-token"),
        )
        .await?,
        None
    );
    assert_eq!(
        load_workflow_run_steps(
            pool,
            "step-read-flow",
            run_id,
            &ids,
            None,
            Some(7),
            Some("stale-token"),
        )
        .await?,
        None
    );
    assert_eq!(
        load_workflow_run_steps(
            pool,
            "step-read-flow",
            run_id,
            &[],
            None,
            Some(7),
            Some("step-read-token"),
        )
        .await?,
        Some(json!({}))
    );
    assert_eq!(
        load_workflow_run_steps(
            pool,
            "step-read-flow",
            "missing-run",
            &ids,
            None,
            None,
            None,
        )
        .await?,
        None
    );

    let single = load_workflow_run_step(pool, "step-read-flow", run_id, "alpha")
        .await?
        .ok_or("seeded run not returned")?;
    assert_eq!(single["header"]["workflowName"], "steps");
    assert_eq!(single["lastSeq"], 7);
    assert_eq!(single["resourceId"], "resource-step-read");
    assert_eq!(single["steps"], json!({"alpha":{"value":5}}));
    let absent_step = load_workflow_run_step(pool, "step-read-flow", run_id, "missing")
        .await?
        .ok_or("seeded run not returned")?;
    assert_eq!(absent_step["steps"], json!({}));
    assert_eq!(
        load_workflow_run_step(pool, "step-read-flow", "missing-run", "alpha").await?,
        None
    );
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
           VALUES ('step-read-flow', $1, 8, 'step-patch', 'sql-null', '[{"op":"set","path":[],"value":1}]')"#,
    ).bind(run_id).execute(pool).await?;
    assert!(matches!(
        load_workflow_run_step(pool, "step-read-flow", run_id, "sql-null").await,
        Err(scarlett_runtime::pg::workflow_step_reads::WorkflowStepReadError::AbsentPatch(id)) if id == "sql-null"
    ));
    Ok(())
}
