use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{projects, types::StepKey};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PROJECT: &str = "host-timing";
type Test = Result<(), Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

async fn driver(pool: &PgPool, run: Uuid) -> Result<(Driver, i16), sqlx::Error> {
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        Uuid::new_v4().to_string(),
        "timing".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn drive(owner: &mut Driver, pool: &PgPool, run: Uuid, expected: &str) -> Test {
    for _ in 0..16 {
        owner.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some(expected) {
            return Ok(());
        }
    }
    Err(format!(
        "expected {expected}, got {}",
        owner::inspect(pool, PROJECT, run).await?
    )
    .into())
}

async fn expire_timer(pool: &PgPool, run: Uuid, kind: &str) -> Test {
    let count = sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind=$2")
        .bind(run).bind(kind).execute(pool).await?.rows_affected();
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn timeout_then_retry_survives_takeover_and_only_one_answer_wins() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes:\n  confirm:\n    step: ask\n    config: {question: 'Confirm?'}\n    budget: {timeout: 5m}\n    retry: {attempts: 2, initial: 1m, max: 2m, jitter: true}\n";
    let run = owner::start_yaml(pool, PROJECT, "timed", source, json!({})).await?;
    let (mut first, shard) = driver(pool, run).await?;
    first.tick().await?;
    expire_timer(pool, run, "timeout").await?;
    first.tick().await?;
    let observed =
        sqlx::query("SELECT due_at, attempt FROM flow.timer WHERE run_id=$1 AND kind='retry'")
            .bind(run)
            .fetch_one(pool)
            .await?;
    let deadline: chrono::DateTime<chrono::Utc> = observed.try_get("due_at")?;
    assert_eq!(observed.try_get::<i32, _>("attempt")?, 1);
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run).await?;
    second.tick().await?;
    let retained: Vec<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT due_at FROM flow.timer WHERE run_id=$1 AND kind='retry'")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(retained, [deadline]);
    expire_timer(pool, run, "retry").await?;
    second.tick().await?;
    let key = StepKey {
        run_id: run,
        execution: 0,
        firing: 1,
        attempt: 2,
    };
    assert!(!owner::answer(pool, PROJECT, StepKey { attempt: 1, ..key }, json!("late")).await?);
    assert!(owner::answer(pool, PROJECT, key, json!("yes")).await?);
    assert!(!owner::answer(pool, PROJECT, key, json!("duplicate")).await?);
    drive(&mut second, pool, run, "success").await?;
    let attempts: Vec<i32> =
        sqlx::query_scalar("SELECT attempt FROM flow.step WHERE run_id=$1 ORDER BY attempt")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(attempts, [1, 2]);
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["outcomes"][0]["output"], "yes");
    assert_eq!(report["outcomes"][0]["attempts"], 2);
    let timers: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(timers, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn restart_pins_distinct_execution_history_and_bypasses_target_join() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "entry: begin\nnodes:\n  begin: {step: noop, next: {to: next_run, restart: true}}\n  next_run: {step: noop, config: {generation: '${{ generation }}'}}\n";
    let run = owner::start_yaml(pool, PROJECT, "restart", source, json!({})).await?;
    let (mut owner, _) = driver(pool, run).await?;
    drive(&mut owner, pool, run, "success").await?;
    let executions:Vec<(i32,i64,i64)> = sqlx::query_as("SELECT execution,min(first_seq),sum(count) FROM flow.record WHERE run_id=$1 GROUP BY execution ORDER BY execution")
        .bind(run).fetch_all(pool).await?;
    assert_eq!(executions.len(), 2);
    assert!(
        executions
            .iter()
            .enumerate()
            .all(|(i, &(n, first, count))| n == i as i32 && first == 0 && count > 1)
    );
    let steps: Vec<(i32, i64)> =
        sqlx::query_as("SELECT execution,firing FROM flow.step WHERE run_id=$1 ORDER BY execution")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(steps, [(0, 1), (1, 1)]);
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["outcomes"][0]["node"], "next_run");
    assert_eq!(report["outcomes"][0]["output"]["generation"], 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn nested_wait_received_once_and_root_kill_reaches_child() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes:\n  child:\n    step: workflow\n    config:\n      workflow: |\n        nodes:\n          confirm: {step: ask, config: {question: 'Ready?'}}\n";
    let run = owner::start_yaml(pool, PROJECT, "tree", source, json!({})).await?;
    let (mut owner, _) = driver(pool, run).await?;
    for (key, stop) in [("tree", false), ("killed", true)] {
        let parent = owner::start_yaml(pool, PROJECT, key, source, json!({})).await?;
        for _ in 0..6 {
            owner.tick().await?;
        }
        let children: Vec<Uuid> =
            sqlx::query_scalar("SELECT run_id FROM flow.run WHERE parent_run=$1")
                .bind(parent)
                .fetch_all(pool)
                .await?;
        assert_eq!(children.len(), 1);
        let child = children[0];
        let expected = if stop {
            assert!(
                owner::control(
                    pool,
                    PROJECT,
                    parent,
                    "stop-tree",
                    &Event::Kill(Target::Root)
                )
                .await?
            );
            "cancelled"
        } else {
            let step = StepKey {
                run_id: child,
                execution: 0,
                firing: 1,
                attempt: 1,
            };
            assert!(owner::answer(pool, PROJECT, step, json!("continue")).await?);
            "success"
        };
        drive(&mut owner, pool, child, expected).await?;
        drive(&mut owner, pool, parent, expected).await?;
        let live: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id IN ($1,$2) AND state IN ('queued','running')")
            .bind(parent).bind(child).fetch_one(pool).await?;
        assert_eq!(live, 0);
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn report_uses_project_log_and_names_the_unreached_terminal() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "finish: skipped\nnodes:\n  choose:\n    step: noop\n    select: [{to: taken, when: true}, {to: skipped}]\n  taken: {step: noop}\n  skipped: {step: noop}\n";
    let run = owner::start_yaml(pool, PROJECT, "branch", source, json!({})).await?;
    let (mut owner, _) = driver(pool, run).await?;
    drive(&mut owner, pool, run, "failed").await?;
    assert!(matches!(
        owner::inspect(pool, "different", run).await,
        Err(sqlx::Error::RowNotFound)
    ));
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(
        report["never_ran"],
        json!([{"node":"skipped","waiting_on":["choose"]}])
    );
    assert_eq!(report["active"], json!([]));
    assert_eq!(report["cost_microusd"], 0);
    assert_eq!(report["outcomes"][1]["node"], "taken");
    sqlx::query("UPDATE flow.record SET body=set_byte(body, 0, 0) WHERE run_id=$1 AND first_seq=0")
        .bind(run)
        .execute(pool)
        .await?;
    let damaged = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(damaged["history_error"], "invalid_history");
    assert!(damaged.get("outcomes").is_none());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn nine_noops_per_run_share_durable_turns() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let mut source = String::from("nodes:\n");
    for i in 0..9 {
        source.push_str(&format!("  task{i}:\n    step: noop\n"));
        if i < 8 {
            source.push_str(&format!("    next: task{}\n", i + 1));
        }
    }
    let mut runs = Vec::new();
    for i in 0..16 {
        runs.push(
            owner::start_yaml(pool, PROJECT, &format!("nine-{i}"), &source, json!({})).await?,
        );
    }
    let (mut owner, _) = driver(pool, runs[0]).await?;
    let timer = std::time::Instant::now();
    let mut max_batch = 0;
    for _ in 0..10 {
        max_batch = max_batch.max(owner.tick().await?);
    }
    let elapsed = timer.elapsed();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE status='success' AND project_id=$1",
    )
    .bind(PROJECT)
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 16);
    assert_eq!(max_batch, 16);
    let completed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE state='done' AND run_id=ANY($1)")
            .bind(&runs)
            .fetch_one(pool)
            .await?;
    assert_eq!(completed, 16 * 9);
    eprintln!("nine-step smoke: {count} runs, {completed} steps in {elapsed:?}");
    Ok(())
}
