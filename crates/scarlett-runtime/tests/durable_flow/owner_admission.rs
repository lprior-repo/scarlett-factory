use scarlett_runtime::flow::{owner::{self, Owner, StandardPolicy}, store::{projects, types::StepKey}};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
type Test = Result<(), Box<dyn std::error::Error>>;

async fn begin(pool: &PgPool, project: &str, src: &str, input: Value) -> Result<(Owner<StandardPolicy>, Uuid), Box<dyn std::error::Error>> {
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, project, "p", src, input).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1").bind(run).fetch_one(pool).await?;
    let mut d = Owner::new(pool.clone(), "probe".into(), "probe-m".into(), StandardPolicy { model_cost: 19, ..StandardPolicy::default() });
    assert!(d.claim(shard).await?);
    Ok((d, run))
}
async fn n(pool: &PgPool, sql: &str, run: Uuid) -> Result<i64, sqlx::Error> { sqlx::query_scalar(sql).bind(run).fetch_one(pool).await }
const OPEN: &str = "SELECT count(*) FROM flow.step WHERE run_id=$1 AND state='queued' AND queue='wait'";
const UNAPPLIED: &str = "SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NULL";

#[tokio::test]
async fn direct_admission_timer_overflow_admits_all_thousand_steps() -> Test {
    let db = super::fixture().await?; let pool = &db.pool;
    let src = r#"entry: start
finish: joined
nodes:
  start: {step: noop, parallel: [a, gate]}
  a:
    step: ask
    config: {question: "a"}
    budget: {timeout: 5m}
    retry: {attempts: 3, initial: 1m, max: 2m, on_timeout: true}
  gate:
    step: ask
    config: {question: "gate"}
    budget: {timeout: 5m}
    next: {to: each, when: "${{ true }}"}
  each:
    step: ask
    config: {question: "${{ item }}"}
    budget: {timeout: 5m}
    for_each: {items: "${{ params.items }}", parallel: true, max_parallel: 1000, until: joined}
    next: joined
  joined: {step: noop}
"#;
    let items: Vec<usize> = (0..1000).collect();
    let (mut d, run) = begin(pool, "zz-direct", src, json!({"params":{"items":items}})).await?;
    for _ in 0..4 { d.tick().await?; }
    assert_eq!(n(pool, OPEN, run).await?, 2);
    sqlx::query("UPDATE flow.timer t SET due_at = clock_timestamp() - CASE WHEN t.firing = (SELECT min(firing) FROM flow.timer WHERE run_id=$1) THEN interval '9 seconds' ELSE interval '1 second' END WHERE run_id=$1").bind(run).execute(pool).await?;
    for i in 0..4 { d.tick().await?; println!("tick {i} status {:?} open {}", projects::status(pool, "zz-direct", run).await?, n(pool, OPEN, run).await?); }
    let result: Option<String> = sqlx::query_scalar("SELECT to_jsonb(r)::text FROM (SELECT status FROM flow.run WHERE run_id=$1) r").bind(run).fetch_one(pool).await?;
    println!("{result:?}");
    assert_eq!(projects::status(pool, "zz-direct", run).await?.as_deref(), Some("running"));
    assert_eq!(n(pool, OPEN, run).await?, 1000);
    Ok(())
}

#[tokio::test]
async fn capped_pass_is_not_rescheduled_beyond_capacity() -> Test {
    let db = super::fixture().await?; let pool = &db.pool;
    let src = "entry: each\nfinish: joined\nnodes:\n  each:\n    step: ask\n    config: {question: \"${{ item }}\"}\n    budget: {timeout: 5m}\n    retry: {attempts: 3, initial: 1h, max: 2h, on_timeout: true}\n    for_each: {items: \"${{ params.items }}\", parallel: true, max_parallel: 1600, until: joined}\n    next: joined\n  joined: {step: noop}\n";
    let items: Vec<usize> = (0..1600).collect();
    let (mut d, run) = begin(pool, "zz-cap", src, json!({"params":{"items":items}})).await?;
    for _ in 0..4 { d.tick().await?; }
    assert_eq!(n(pool, OPEN, run).await?, 1000);
    sqlx::query("UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second' WHERE run_id=$1 AND firing IN (SELECT firing FROM flow.timer WHERE run_id=$1 ORDER BY firing LIMIT 512)").bind(run).execute(pool).await?;
    for i in 0..20 { d.tick().await?; if i < 3 || i == 19 { println!("tick {i} status {:?} open {} timers {}", projects::status(pool, "zz-cap", run).await?, n(pool, OPEN, run).await?, n(pool, "SELECT count(*) FROM flow.timer WHERE run_id=$1", run).await?); } }
    assert_eq!(n(pool, OPEN, run).await?, 1000);
    Ok(())
}

#[tokio::test]
async fn acknowledged_acquisition_then_answer_admits_scope() -> Test {
    let db = super::fixture().await?; let pool = &db.pool;
    let src = r#"scopes: [shared]
nodes:
  start: {step: noop, parallel: [ask, model]}
  ask: {step: ask, config: {question: "go?"}}
  model: {step: model, config: {prompt: answer}, scope: shared, next: verify}
  verify: {run: 'exit 0', scope: shared}
"#;
    let (mut d, run) = begin(pool, "zz-ack", src, json!({})).await?;
    sqlx::query("UPDATE flow.budget SET ceiling = 0 WHERE project_id = 'zz-ack'").execute(pool).await?;
    for _ in 0..3 { d.tick().await?; }
    let acq = "SELECT count(*) FROM flow.scope WHERE run_id=$1 AND state='acquiring'";
    assert_eq!(n(pool, acq, run).await?, 0);
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling) VALUES('zz-ack',19) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling").execute(pool).await?;
    let (ask,): (i64,) = sqlx::query_as("SELECT firing FROM flow.step WHERE run_id=$1 AND queue='wait' AND state='queued'").bind(run).fetch_one(pool).await?;
    let mut accepted = 0;
    for firing in 1..=3 { if firing != ask && owner::recheck(pool, "zz-ack", StepKey{run_id:run,execution:0,firing,attempt:1}, &format!("f{firing}")).await.unwrap_or(false) { accepted += 1; } }
    assert_eq!(accepted, 1);
    d.tick().await?;
    assert_eq!(n(pool, acq, run).await?, 1);
    assert!(owner::answer(pool, "zz-ack", StepKey{run_id:run,execution:0,firing:ask,attempt:1}, json!("yes")).await?);
    for i in 0..3 { d.tick().await?; println!("tick {i} unapplied {}", n(pool, UNAPPLIED, run).await?); if i == 0 { assert_eq!(n(pool, UNAPPLIED, run).await?, 0, "first tick after answer"); } }
    Ok(())
}
