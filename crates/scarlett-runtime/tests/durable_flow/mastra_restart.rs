
use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Restarted},
    steps::{Job, results},
    store::steps,
};
use serde_json::json;

use super::mastra_support::{
    PROJECT, Test, budget, drive, log_fingerprint, owner as driver, result, shard_of, status,
};

const CHAIN: &str = r#"nodes:
  step1:
    step: model
    config: {prompt: one, input: '${{ params.n }}'}
    next: step2
  step2:
    step: model
    config: {prompt: two, input: '${{ nodes.step1.output }}'}
"#;

#[tokio::test]
async fn finished_and_foreign_runs_are_not_restarted() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 7}})).await?;
    let mut o = driver(pool, run, "o1").await?;
    assert_eq!(drive(&mut o, pool, run).await?, ["step1", "step2"]);
    let before = log_fingerprint(pool, run).await?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Settled("success".into()));
    assert_eq!(owner::restart(pool, "other", run).await?, Restarted::Missing);
    assert_eq!(owner::restart(pool, PROJECT, uuid::Uuid::new_v4()).await?, Restarted::Missing);
    assert_eq!(log_fingerprint(pool, run).await?, before);
    assert_eq!(result(pool, run).await?, json!({"node": "step2", "saw": {"node": "step1", "saw": 7}}));
    Ok(())
}

#[tokio::test]
async fn interrupted_run_restarts_without_rerunning_settled_steps() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 7}})).await?;
    let mut o = driver(pool, run, "o1").await?;
    let mut claimed = None;
    for _ in 0..20 {
        o.tick().await?;
        if let Some(c) = steps::claim(pool, "model", "mastra", "w1", 30_000).await? {
            let job: Job = serde_json::from_str(&c.body)?;
            if job.node == "step1" {
                let out = Outcome::new(Status::Success, json!({"node": "step1", "saw": job.config["input"]}));
                steps::complete(pool, &c, &results::finish(c.key, out)?).await?;
                continue;
            }
            claimed = Some(c);
            break;
        }
    }
    let claim = claimed.ok_or("step2 was never claimed")?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Owned);

    drop(o);
    super::expire(pool, shard_of(pool, run).await?).await?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Owned);
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND state = 'running'")
        .bind(run)
        .execute(pool)
        .await?;
    let verdict = owner::restart(pool, PROJECT, run).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![claim.key], failed: vec![] });
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Idle);

    let mut next = driver(pool, run, "o2").await?;
    assert_eq!(drive(&mut next, pool, run).await?, ["step2"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node": "step2", "saw": {"node": "step1", "saw": 7}}));
    let same = owner::compare_run(pool, PROJECT, run, None, CHAIN).await?;
    assert_eq!(same["matched"], true);
    Ok(())
}
