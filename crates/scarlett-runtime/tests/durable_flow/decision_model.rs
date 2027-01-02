use scarlett_runtime::flow::store::{
    decision_model::{Candidate, CompletionEffect, CompletionObservation, choose_claim, completion_effect},
    steps,
    types::StepKey,
};
use sqlx::PgPool;

async fn seed(pool: &PgPool, name: &str, machine: &str, age: i64) -> Result<StepKey, sqlx::Error> {
    let run_id = crate::seed_run(pool, "decision-model", name, "{}", 1, "{}", None).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run_id).fetch_one(pool).await?;
    sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, created_at) VALUES ($1,0,1,0,$2,'model-check',$3,'safe',$4,'queued',clock_timestamp()-($5::bigint * interval '1 second'))")
        .bind(run_id).bind(shard).bind(machine).bind(super::pack("{}"))
        .bind(age).execute(pool).await?;
    Ok(StepKey { run_id, execution: 0, firing: 1, attempt: 0 })
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn reference_predictions_match_claim_and_completion_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let global = seed(pool, "global", "", 100).await?;
    let pinned = seed(pool, "pinned", "machine-a", 10).await?;
    let candidate = |key, machine, created_order| Candidate {
        key, queue: "model-check", machine, queued: true, run_active: true,
        held: false, timer_due: false, local_lease: false, version_matches: true, created_order,
    };
    let candidates = [candidate(global, "", 0), candidate(pinned, "machine-a", 1)];
    let predicted = choose_claim(&candidates, "model-check", "machine-a");
    let claim = steps::claim(pool, "model-check", "machine-a", "worker", 30_000).await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing".into()))?;
    assert_eq!(predicted, Some(claim.key));
    assert_eq!(claim.key, pinned);
    let baseline: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id=$1")
        .bind(pinned.run_id).fetch_one(pool).await?;
    let mut observation = CompletionObservation { running: true, same_claim: false, lease_live: true,
        signalled: false, timer_due: false, inbox_available: true };
    let mut stale = scarlett_runtime::flow::store::types::StepClaim {
        key: claim.key, claim_no: claim.claim_no + 1, owner: claim.owner.clone(),
        body: claim.body.clone(), signal: None, repeat: claim.repeat,
    };
    assert_eq!(completion_effect(observation), CompletionEffect::Rejected);
    assert!(!steps::complete(pool, &stale, "{\"ok\":true}").await?);
    let unchanged: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id=$1")
        .bind(pinned.run_id).fetch_one(pool).await?;
    assert_eq!(unchanged, baseline);
    observation.same_claim = true;
    assert_eq!(completion_effect(observation), CompletionEffect::FinishAndEnqueue);
    assert!(steps::complete(pool, &claim, "{\"ok\":true}").await?);
    let state: String = sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id=$1 AND execution=0 AND firing=1 AND attempt=0")
        .bind(pinned.run_id).fetch_one(pool).await?;
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id=$1")
        .bind(pinned.run_id).fetch_one(pool).await?;
    assert_eq!(state, "done");
    assert_eq!(after, baseline + 1);
    stale.claim_no = claim.claim_no;
    observation.running = false;
    assert_eq!(completion_effect(observation), CompletionEffect::Rejected);
    assert!(!steps::complete(pool, &stale, "{\"ok\":true}").await?);
    let final_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id=$1")
        .bind(pinned.run_id).fetch_one(pool).await?;
    assert_eq!(final_count, after);
    Ok(())
}
