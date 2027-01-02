use scarlett_runtime::flow::{
    owner::{self, Restarted, Stop},
    store::steps,
};
use serde_json::json;

use super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver, status};

const CHAIN: &str = r#"nodes:
  step1:
    step: model
    config: {prompt: one, input: '${{ params.n }}'}
    next: step2
  step2:
    step: model
    config: {prompt: two, input: '${{ nodes.step1.output }}'}
"#;

async fn claim_first_step(pool: &sqlx::PgPool, run: uuid::Uuid) -> Result<scarlett_runtime::flow::store::types::StepKey, Box<dyn std::error::Error>> {
    let mut o = driver(pool, run, "o1").await?;
    let mut claimed = None;
    for _ in 0..20 {
        o.tick().await?;
        claimed = steps::claim(pool, "model", "agent_api", "w", 30_000).await?;
        if claimed.is_some() {
            break;
        }
    }
    drop(o);
    Ok(claimed.ok_or("no step claimed")?.key)
}

async fn lapse(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second'")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE state = 'running' AND claim_until IS NOT NULL")
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn restart_names_a_lapsed_lease_instead_of_claiming_ownership() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 3}})).await?;
    let key = claim_first_step(pool, run).await?;
    sqlx::query(
        "UPDATE flow.step s SET local_lease = h.lease_no, claimed_by = NULL, claim_until = NULL
         FROM flow.shard h WHERE h.shard = s.shard AND s.run_id = $1 AND s.state = 'running'",
    )
    .bind(run)
    .execute(pool)
    .await?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Owned);
    lapse(pool).await?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::AwaitingTakeover(vec![key]));
    let mut next = driver(pool, run, "o2").await?;
    drive(&mut next, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    Ok(())
}

async fn restart_with(signal: Option<&str>, repeat: Option<&str>) -> Result<(Restarted, scarlett_runtime::flow::store::types::StepKey), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 3}})).await?;
    let key = claim_first_step(pool, run).await?;
    lapse(pool).await?;
    sqlx::query("UPDATE flow.step SET signal = COALESCE($2, signal), repeat = COALESCE($3, repeat) WHERE run_id = $1 AND state = 'running'")
        .bind(run)
        .bind(signal)
        .bind(repeat)
        .execute(pool)
        .await?;
    Ok((owner::restart(pool, PROJECT, run).await?, key))
}

#[tokio::test]
async fn restart_reports_cancelled_steps_as_cancelled() -> Test {
    let (verdict, key) = restart_with(Some("cancel"), None).await?;
    assert_eq!(verdict, Restarted::Interrupted { requeued: vec![], failed: vec![], stopped: vec![(key, Stop::Cancelled)] });
    Ok(())
}

#[tokio::test]
async fn restart_reports_killed_steps_as_killed() -> Test {
    let (verdict, key) = restart_with(Some("kill"), None).await?;
    assert_eq!(verdict, Restarted::Interrupted { requeued: vec![], failed: vec![], stopped: vec![(key, Stop::Killed)] });
    Ok(())
}

#[tokio::test]
async fn restart_reports_unrepeatable_steps_as_uncertain() -> Test {
    let (verdict, key) = restart_with(None, Some("never")).await?;
    assert_eq!(verdict, Restarted::Interrupted { requeued: vec![], failed: vec![], stopped: vec![(key, Stop::Uncertain)] });
    Ok(())
}
