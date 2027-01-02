use super::*;

#[tokio::test]
async fn replay_preserves_a_recorded_publication_without_dispatch() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let policy = StandardPolicy {
        approve_publish: true,
        ..StandardPolicy::default()
    };
    let run = owner::start_yaml(
        pool,
        PROJECT,
        "publication-replay",
        "nodes: {publish: {step: publish, config: {branch: release}}}",
        json!({}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT)
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(pool.to_owned(), "publication-replay-owner".into(), MACHINE.into(), policy);
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    let claim = steps::claim(pool, "publish", MACHINE, "reference-worker", 30_000)
        .await?
        .ok_or("publication not dispatched")?;
    assert_eq!(claim.key.run_id, run);
    let output = json!({"commit": "0123456789abcdef0123456789abcdef01234567"});
    let completion = results::finish(claim.key, Outcome::new(Status::Success, output.clone()))?;
    sqlx::query("INSERT INTO flow.effect_receipt (run_id, execution, firing, attempt, claim_no, org_id, project_id, remote, target, revision, outcome) VALUES ($1,$2,$3,$4,$5,'org',$6,'https://example.com/repo','refs/heads/scarlett/candidate',$7,$8)")
        .bind(run).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt)
        .bind(claim.claim_no).bind(PROJECT).bind("0123456789abcdef0123456789abcdef01234567")
        .bind(super::super::pack(&completion)).execute(pool).await?;
    assert!(steps::complete(pool, &claim, &completion).await?);
    driver.tick().await?;

    let before = finished(pool, run, "success").await?;
    assert_eq!(before["outcomes"][0]["output"], output);
    for _ in 0..2 {
        assert_eq!(owner::replay_run(pool, PROJECT, run, Some(0)).await?, json!({
            "execution": 0, "records": before["next_seq"], "finished": true, "status": "success"
        }));
    }
    assert!(steps::claim(pool, "publish", MACHINE, "second-worker", 30_000).await?.is_none());
    assert_eq!(owner::inspect(pool, PROJECT, run).await?, before);
    Ok(())
}
