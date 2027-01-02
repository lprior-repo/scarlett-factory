
use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Restarted},
    steps::{Job, results},
    store::steps,
};
use serde_json::json;

use super::agent_api_support::{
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
async fn resume_before_root_declaration_uses_the_fallback_policy() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "stall_timeout: 1000\nnodes:\n  work:\n    step: noop\n";
    let run = owner::start_yaml(pool, PROJECT, "before-root", source, json!({})).await?;
    sqlx::query("UPDATE flow.run SET created_at = clock_timestamp() - interval '2 seconds' WHERE project_id = $1 AND run_id = $2")
        .bind(PROJECT).bind(run).execute(pool).await?;
    assert_eq!(owner::restart(pool, "other", run).await?, Restarted::Missing);
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Cancelled);
    let (state, bytes): (String, Vec<u8>) = sqlx::query_as("SELECT status, result FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(state, "stalled");
    assert_eq!(scarlett_runtime::flow::store::codec::unpack(&bytes)?, r#"{"reason":"run_inactivity_timeout"}"#);
    let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1 AND state IN ('queued', 'running')")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(tasks, 0);
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Settled("stalled".into()));
    Ok(())
}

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
        if let Some(c) = steps::claim(pool, "model", "agent_api", "w1", 30_000).await? {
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

async fn lapse_claims_and_leases(pool: &sqlx::PgPool) -> Test {
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second'")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE state = 'running'")
        .execute(pool)
        .await?;
    Ok(())
}

async fn step_state(pool: &sqlx::PgPool, key: scarlett_runtime::flow::store::types::StepKey) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn restart_resolves_only_the_named_run() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let first = owner::start_yaml(pool, PROJECT, "a", CHAIN, json!({"params": {"n": 1}})).await?;
    let second = owner::start_yaml(pool, PROJECT, "b", CHAIN, json!({"params": {"n": 2}})).await?;
    let mut owners = vec![driver(pool, first, "oa").await?];
    if shard_of(pool, second).await? != shard_of(pool, first).await? {
        owners.push(driver(pool, second, "ob").await?);
    }
    let mut claims = Vec::new();
    for _ in 0..20 {
        for o in owners.iter_mut() {
            o.tick().await?;
        }
        while let Some(c) = steps::claim(pool, "model", "agent_api", "w", 30_000).await? {
            claims.push(c.key);
        }
        if claims.len() == 2 {
            break;
        }
    }
    assert_eq!(claims.len(), 2);
    drop(owners);
    lapse_claims_and_leases(pool).await?;
    let mine = claims.iter().find(|key| key.run_id == first).copied().ok_or("no claim for first run")?;
    let other = claims.iter().find(|key| key.run_id == second).copied().ok_or("no claim for second run")?;
    let verdict = owner::restart(pool, PROJECT, first).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![mine], failed: vec![] });
    assert_eq!(step_state(pool, mine).await?, "queued");
    assert_eq!(step_state(pool, other).await?, "running");
    Ok(())
}

#[tokio::test]
async fn restart_reports_the_recorded_failure_class() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 3}})).await?;
    let mut o = driver(pool, run, "o1").await?;
    let mut claimed = None;
    for _ in 0..20 {
        o.tick().await?;
        claimed = steps::claim(pool, "model", "agent_api", "w", 30_000).await?;
        if claimed.is_some() {
            break;
        }
    }
    let key = claimed.ok_or("no step claimed")?.key;
    drop(o);
    lapse_claims_and_leases(pool).await?;
    sqlx::query("UPDATE flow.step SET claim_no = 5 WHERE run_id = $1 AND state = 'running'")
        .bind(run)
        .execute(pool)
        .await?;
    let verdict = owner::restart(pool, PROJECT, run).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![], failed: vec![key] });
    assert_eq!(step_state(pool, key).await?, "done");
    let body: Vec<u8> = sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
        .bind(run)
        .bind(format!("step:{}:{}:{}", key.execution, key.firing, key.attempt))
        .fetch_one(pool)
        .await?;
    let recorded: serde_json::Value = serde_json::from_str(&super::unpack(&body))?;
    assert_eq!(recorded["class"], "worker_lost");
    Ok(())
}
