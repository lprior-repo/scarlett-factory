use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{projects, types::StepKey},
};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const ITEMS: usize = 1_001;
const ACTIVE_LIMIT: usize = 1_000;
const SOURCE: &str = r#"entry: each
finish: joined
nodes:
  each:
    step: ask
    config: {question: "${{ item }}"}
    for_each: {items: "${{ params.items }}", parallel: true, max_parallel: 1001, until: joined}
    next: joined
  joined:
    step: noop
    config: {received: "${{ inputs }}"}
"#;

type Test = Result<(), Box<dyn std::error::Error>>;

async fn waiting(pool: &PgPool, run: Uuid) -> Result<Vec<StepKey>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'
         ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(StepKey {
                run_id: run,
                execution: row.try_get("execution")?,
                firing: row.try_get("firing")?,
                attempt: row.try_get("attempt")?,
            })
        })
        .collect()
}

#[tokio::test]
async fn parallel_steps_beyond_the_active_limit_are_admitted_as_slots_free() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-wide-fanout-{}", Uuid::new_v4());
    let items: Vec<usize> = (0..ITEMS).collect();
    let run = owner::start_yaml(
        pool,
        &project,
        "wide",
        SOURCE,
        json!({"params": {"items": items}}),
    )
    .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "wide-fanout-owner".into(),
        "wide-fanout-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    let mut answered = 0usize;
    for _ in 0..4_000 {
        driver.tick().await?;
        let open = waiting(pool, run).await?;
        assert!(open.len() <= ACTIVE_LIMIT, "{} active", open.len());
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
        if let Some(key) = open.first() {
            assert!(owner::answer(pool, &project, *key, json!("ok")).await?);
            answered += 1;
        }
    }
    assert_eq!(answered, ITEMS);
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("success"),
        "{}",
        owner::inspect(pool, &project, run).await?
    );
    Ok(())
}

const HALF: usize = 501;

fn wide_source(node: &str, extra: &str) -> String {
    format!(
        "entry: each\nfinish: joined\nnodes:\n  each:\n    {node}\n{extra}    for_each: {{items: \"${{{{ params.items }}}}\", parallel: true, max_parallel: {HALF}, until: joined}}\n    next: joined\n  joined:\n    step: noop\n"
    )
}

async fn start_wide(
    pool: &PgPool,
    project: &str,
    source: &str,
) -> Result<(Owner<StandardPolicy>, Uuid), Box<dyn std::error::Error>> {
    owner::install(pool).await?;
    let items: Vec<usize> = (0..HALF).collect();
    let run = owner::start_yaml(pool, project, "half", source, json!({"params": {"items": items}}))
        .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "half-fanout-owner".into(),
        "half-fanout-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    Ok((driver, run))
}

async fn timer_count(pool: &PgPool, run: Uuid, kind: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id = $1 AND kind = $2")
        .bind(run)
        .bind(kind)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn cancelling_501_running_steps_signals_all_and_cancels_the_run() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("owner-half-cancel-{}", Uuid::new_v4());
    let source = wide_source("step: ask\n    config: {question: \"${{ item }}\"}", "    budget: {timeout: 5m}\n");
    let (mut driver, run) = start_wide(pool, &project, &source).await?;
    for _ in 0..8 {
        driver.tick().await?;
    }
    assert_eq!(waiting(pool, run).await?.len(), HALF);
    assert_eq!(timer_count(pool, run, "timeout").await?, i64::try_from(HALF)?);
    assert!(owner::control(pool, &project, run, "cancel-all", &Event::Cancel(Target::Root)).await?);
    driver.tick().await?;
    let signalled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND signal = 'cancel'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(signalled, 501);
    for _ in 0..8 {
        driver.tick().await?;
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("cancelled")
    );
    Ok(())
}

#[tokio::test]
async fn five_hundred_one_noops_joined_by_one_successor_complete_the_run() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("owner-half-noop-{}", Uuid::new_v4());
    let source = wide_source("step: noop", "");
    let (mut driver, run) = start_wide(pool, &project, &source).await?;
    for _ in 0..16 {
        driver.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            return Ok(());
        }
    }
    Err(format!("run did not finish: {}", owner::inspect(pool, &project, run).await?).into())
}

const BLOCKED_SOURCE: &str = r#"entry: start
finish: joined
nodes:
  start:
    step: noop
    parallel: [each, first, second, mid]
  mid:
    step: noop
    next: flag
  each:
    step: ask
    config: {question: "${{ item }}"}
    for_each: {items: "${{ params.items }}", parallel: true, max_parallel: 1000, until: joined}
    next: joined
  first:
    step: model
    config: {prompt: one}
  second:
    step: model
    config: {prompt: two}
  flag:
    step: noop
  joined:
    step: noop
"#;

async fn active_nodes(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let report = owner::inspect(pool, project, run).await?;
    let nodes = report["active"]
        .as_array()
        .ok_or("no active list")?
        .iter()
        .filter_map(|item| item["node"].as_str().map(str::to_owned))
        .collect();
    Ok(nodes)
}

#[tokio::test]
async fn blocked_models_ahead_of_waiting_steps_do_not_use_up_the_free_slot() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-blocked-window-{}", Uuid::new_v4());
    let items: Vec<usize> = (0..ACTIVE_LIMIT).collect();
    let run = owner::start_yaml(
        pool,
        &project,
        "blocked",
        BLOCKED_SOURCE,
        json!({"params": {"items": items}}),
    )
    .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "blocked-owner".into(),
        "blocked-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..12 {
        driver.tick().await?;
    }
    assert_eq!(waiting(pool, run).await?.len(), ACTIVE_LIMIT);
    let after = active_nodes(pool, &project, run).await?;
    let rest: Vec<&String> = after.iter().filter(|n| !n.starts_with("each")).collect();
    assert_eq!(rest, ["first", "second"]);
    Ok(())
}

const WAVE: usize = 1_512;

#[tokio::test]
async fn wide_timeout_wave_with_retry_stays_within_the_timer_limit() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timeout-wave-{}", Uuid::new_v4());
    let source = format!(
        "entry: each\nfinish: joined\nnodes:\n  each:\n    step: ask\n    config: {{question: \"${{{{ item }}}}\"}}\n    budget: {{timeout: 5m}}\n    retry: {{attempts: 3, initial: 1m, max: 2m, jitter: true, on_timeout: true}}\n    for_each: {{items: \"${{{{ params.items }}}}\", parallel: true, max_parallel: {WAVE}, until: joined}}\n    next: joined\n  joined:\n    step: noop\n"
    );
    let items: Vec<usize> = (0..WAVE).collect();
    let run = owner::start_yaml(pool, &project, "wave", &source, json!({"params": {"items": items}}))
        .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "wave-owner".into(),
        "wave-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..4 {
        driver.tick().await?;
    }
    assert_eq!(waiting(pool, run).await?.len(), ACTIVE_LIMIT);
    sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND kind = 'timeout'",
    )
    .bind(run)
    .execute(pool)
    .await?;
    for _ in 0..6 {
        driver.tick().await?;
        assert_eq!(
            projects::status(pool, &project, run).await?.as_deref(),
            Some("running"),
            "{}",
            owner::inspect(pool, &project, run).await?
        );
    }
    let admitted: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT firing) FROM flow.step WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?;
    assert_eq!(admitted, i64::try_from(WAVE)?);
    Ok(())
}
