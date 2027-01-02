use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{self, runs},
};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn owner_for(
    pool: &PgPool,
    run: Uuid,
    name: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn status(pool: &PgPool, run: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn starts_share_a_definition_without_sharing_context_or_accepting_a_broken_pin()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = "start-pins";
    let source = "nodes: {echo: {step: noop, config: {v: '${{ params.name }}'}}}";
    let mut inputs = Vec::new();
    for key in ["first", "second", "third"] {
        let run =
            owner::start_yaml(pool, project, key, source, json!({"params":{"name":key}})).await?;
        inputs.push((run, key));
    }
    let (mut driver, _) = owner_for(pool, inputs[0].0, "start-owner").await?;
    let broken = owner::start_yaml(
        pool,
        project,
        "bad",
        "nodes: {bad: {step: noop}}",
        json!({}),
    )
    .await?;
    sqlx::query("UPDATE flow.graph SET body=convert_to('{}','UTF8') WHERE digest=(SELECT graph_digest FROM flow.run WHERE run_id=$1)")
        .bind(broken).execute(pool).await?;
    let after = owner::start_yaml(
        pool,
        project,
        "fourth",
        source,
        json!({"params":{"name":"fourth"}}),
    )
    .await?;
    inputs.push((after, "fourth"));
    driver.tick().await?;
    driver.tick().await?;
    for (run, key) in inputs {
        let report = owner::inspect(pool, project, run).await?;
        assert_eq!(report["status"], "success", "{report}");
        assert_eq!(report["result"], json!({"v":key}));
    }
    assert_eq!(status(pool, broken).await?, "halted");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn deleted_owed_step_halts_only_that_run_after_owner_takeover() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-recovery-{}", Uuid::new_v4());
    let damaged = owner::start_yaml(
        pool,
        &project,
        "damaged",
        "nodes: {wait: {step: ask, config: {question: Ready}}}\n",
        json!({}),
    )
    .await?;
    let healthy = owner::start_yaml(
        pool,
        &project,
        "healthy",
        "nodes: {work: {step: noop}}\n",
        json!({}),
    )
    .await?;
    let (mut first, shard) = owner_for(pool, damaged, "recovery-a").await?;
    first.tick().await?;
    let owed = sqlx::query(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND state = 'queued' ORDER BY firing LIMIT 1",
    )
    .bind(damaged)
    .fetch_one(pool)
    .await?;
    let execution: i32 = owed.try_get("execution")?;
    let firing: i64 = owed.try_get("firing")?;
    let attempt: i32 = owed.try_get("attempt")?;
    let removed = sqlx::query(
        "DELETE FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(damaged)
    .bind(execution)
    .bind(firing)
    .bind(attempt)
    .execute(pool)
    .await?;
    assert_eq!(removed.rows_affected(), 1);
    super::expire(pool, shard).await?;
    let (mut second, _) = owner_for(pool, damaged, "recovery-b").await?;
    second.tick().await?;
    assert_eq!(status(pool, damaged).await?, "halted");
    assert_eq!(status(pool, healthy).await?, "running");
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step
         WHERE run_id = $1 AND state IN ('queued', 'running')",
    )
    .bind(damaged)
    .fetch_one(pool)
    .await?;
    assert_eq!(active, 0);
    let requeued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND applied_at IS NULL",
    )
    .bind(damaged)
    .fetch_one(pool)
    .await?;
    assert_eq!(requeued, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn corrupt_history_is_rejected_then_restored_history_is_valid() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-history-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "history",
        "nodes: {work: {step: ask, config: {question: Ready}}}\n",
        json!({}),
    )
    .await?;
    let (mut first, shard) = owner_for(pool, run, "history-a").await?;
    first.tick().await?;
    let valid = owner::inspect(pool, &project, run).await?;
    assert!(valid.get("history_error").is_none());
    let original: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.record WHERE run_id = $1 ORDER BY first_seq LIMIT 1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "UPDATE flow.record SET body = set_byte(body, 0, get_byte(body, 0) # 1)
         WHERE run_id = $1 AND first_seq = 0",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let invalid = owner::inspect(pool, &project, run).await?;
    assert_eq!(invalid["history_error"], "invalid_history");
    assert!(
        owner::compare_run(pool, &project, run, None, "nodes: {work: {step: noop}}")
            .await
            .is_err()
    );
    sqlx::query(
        "UPDATE flow.record SET body = $2
         WHERE run_id = $1 AND first_seq = 0",
    )
    .bind(run)
    .bind(original)
    .execute(pool)
    .await?;
    let restored = owner::inspect(pool, &project, run).await?;
    assert!(restored.get("history_error").is_none());
    super::expire(pool, shard).await?;
    let (mut second, _) = owner_for(pool, run, "history-b").await?;
    assert_eq!(second.tick().await?, 0);
    assert_eq!(status(pool, run).await?, "running");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn malformed_frame_metadata_preserves_inspection_status_and_cost() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("frame-metadata-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "metadata",
        "nodes: {work: {step: ask, config: {question: Ready}}}\n",
        json!({}),
    )
    .await?;
    let (mut driver, _) = owner_for(pool, run, "metadata-owner").await?;
    driver.tick().await?;
    sqlx::query("UPDATE flow.record SET reserved_microusd = CASE WHEN first_seq = 0 THEN 17 ELSE 0 END WHERE run_id = $1")
        .bind(run).execute(pool).await?;
    let valid = owner::inspect(pool, &project, run).await?;
    assert!(valid.get("history_error").is_none(), "{valid}");
    assert_eq!(valid["status"], "running");
    assert_eq!(valid["cost_microusd"], 17);
    assert!(
        valid["timeline"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    let length: i64 = sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    for (damage, repair) in [
        (
            "UPDATE flow.record SET count = count + 1 WHERE run_id = $1 AND first_seq = 0",
            "UPDATE flow.record SET count = count - 1 WHERE run_id = $1 AND first_seq = 0",
        ),
        (
            "UPDATE flow.record SET first_seq = 100001 WHERE run_id = $1 AND first_seq = 0",
            "UPDATE flow.record SET first_seq = 0 WHERE run_id = $1 AND first_seq = 100001",
        ),
    ] {
        assert_eq!(
            sqlx::query(damage)
                .bind(run)
                .execute(pool)
                .await?
                .rows_affected(),
            1
        );
        assert_partial_history(pool, &project, run).await?;
        assert_eq!(
            sqlx::query(repair)
                .bind(run)
                .execute(pool)
                .await?
                .rows_affected(),
            1
        );
        assert_eq!(owner::inspect(pool, &project, run).await?, valid);
    }
    for damaged_length in [0, length + 1, 100001] {
        sqlx::query("UPDATE flow.run SET next_seq = $2 WHERE run_id = $1")
            .bind(run)
            .bind(damaged_length)
            .execute(pool)
            .await?;
        assert_partial_history(pool, &project, run).await?;
    }
    sqlx::query("UPDATE flow.run SET next_seq = $2 WHERE run_id = $1")
        .bind(run)
        .bind(length)
        .execute(pool)
        .await?;
    assert_eq!(owner::inspect(pool, &project, run).await?, valid);
    Ok(())
}

async fn assert_partial_history(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<(), sqlx::Error> {
    let report = owner::inspect(pool, project, run).await?;
    assert_eq!(report["history_error"], "invalid_history", "{report}");
    assert_eq!(report["status"], "running");
    assert_eq!(report["cost_microusd"], 17);
    assert_eq!(report["execution_cost_microusd"], 17);
    assert_eq!(report["run_id"], run.to_string());
    assert!(report.get("timeline").is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn corrupt_results_preserve_history_status_and_cost() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("result-corruption-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "result",
        "nodes: {work: {step: noop, config: {answer: 42}}}",
        json!({}),
    )
    .await?;
    let (mut driver, _) = owner_for(pool, run, "result-owner").await?;
    driver.tick().await?;
    driver.tick().await?;
    sqlx::query("UPDATE flow.record SET reserved_microusd = CASE WHEN first_seq = 0 THEN 17 ELSE 0 END WHERE run_id = $1")
        .bind(run).execute(pool).await?;
    let valid = owner::inspect(pool, &project, run).await?;
    assert_eq!(valid["status"], "success");
    assert_eq!(valid["result"], json!({"answer":42}));
    assert_eq!(valid["cost_microusd"], 17);
    assert!(valid.get("history_error").is_none());
    let mut partial = valid.clone();
    partial
        .as_object_mut()
        .ok_or(sqlx::Error::RowNotFound)?
        .remove("result");
    partial["result_error"] = json!("invalid_result");
    for bytes in [Vec::new(), vec![0], empty_result_envelope()] {
        sqlx::query("UPDATE flow.run SET result = $2 WHERE run_id = $1")
            .bind(run)
            .bind(bytes)
            .execute(pool)
            .await?;
        assert_eq!(owner::inspect(pool, &project, run).await?, partial);
    }
    sqlx::query("UPDATE flow.run SET result = decode(repeat('00', $2), 'hex') WHERE run_id = $1")
        .bind(run)
        .bind(
            i32::try_from(scarlett_flow::limits::MAX_LOG_BYTES + 1)
                .map_err(|_| sqlx::Error::RowNotFound)?,
        )
        .execute(pool)
        .await?;
    assert_eq!(owner::inspect(pool, &project, run).await?, partial);
    sqlx::query("UPDATE flow.run SET result = NULL WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await?;
    partial
        .as_object_mut()
        .ok_or(sqlx::Error::RowNotFound)?
        .remove("result_error");
    assert_eq!(owner::inspect(pool, &project, run).await?, partial);
    sqlx::query("UPDATE flow.run SET result = $2 WHERE run_id = $1")
        .bind(run)
        .bind(super::pack("{\"answer\":42}"))
        .execute(pool)
        .await?;
    assert_eq!(owner::inspect(pool, &project, run).await?, valid);
    Ok(())
}

fn empty_result_envelope() -> Vec<u8> {
    let mut bytes = super::pack("null");
    bytes.truncate(60);
    bytes[12..16].copy_from_slice(&0_u32.to_le_bytes());
    bytes[16..48].copy_from_slice(blake3::hash(&[]).as_bytes());
    let checksum = blake3::hash(&bytes[..48]);
    bytes[48..60].copy_from_slice(&checksum.as_bytes()[..12]);
    bytes
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lease_theft_and_expiry_require_a_fresh_owner() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-lease-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "lease",
        "nodes: {work: {step: noop}}\n",
        json!({}),
    )
    .await?;
    let (mut first, shard) = owner_for(pool, run, "lease-a").await?;
    sqlx::query(
        "UPDATE flow.shard SET lease_no = lease_no + 1, lease_owner = 'theft',
         lease_until = clock_timestamp() + interval '1 minute' WHERE shard = $1",
    )
    .bind(shard)
    .execute(pool)
    .await?;
    assert_eq!(first.tick().await?, 0);
    assert_eq!(status(pool, run).await?, "running");
    super::expire(pool, shard).await?;
    let (mut second, _) = owner_for(pool, run, "lease-b").await?;
    assert!(second.tick().await? > 0);
    assert!(second.tick().await? > 0);
    assert_eq!(status(pool, run).await?, "success");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_finishes_its_version_and_leaves_the_other_untouched() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-version-{}", Uuid::new_v4());
    let v1 = owner::start_yaml(
        pool,
        &project,
        "v1",
        "nodes: {work: {step: noop}}\n",
        json!({}),
    )
    .await?;
    store::shard::provision(pool, 2).await?;
    let v2 = runs::start_compiled(
        pool,
        &project,
        "v2",
        "nodes: {work: {step: noop}}\n",
        &super::pack("{}"),
        2,
        "{}",
        None,
    )
    .await?;
    let versions: Vec<i32> = sqlx::query_scalar(
        "SELECT engine_version FROM flow.run WHERE run_id = ANY($1) ORDER BY engine_version",
    )
    .bind(&[v1, v2][..])
    .fetch_all(pool)
    .await?;
    assert_eq!(versions, [1, 2]);
    let (mut driver, _) = owner_for(pool, v1, "owner-v1").await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(v2)
        .fetch_one(pool)
        .await?;
    assert!(!driver.claim(shard).await?);
    driver.tick().await?;
    driver.tick().await?;
    assert_eq!(status(pool, v1).await?, "success");
    assert_eq!(status(pool, v2).await?, "running");
    assert_eq!(
        owner::inspect(pool, &project, v2).await?["history_error"],
        "unsupported_version"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn prior_execution_is_project_scoped_and_replayed_separately() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes:\n  first: {step: noop, next: {to: second, restart: true}}\n  second: {step: noop}\n";
    let run = owner::start_yaml(pool, "restart-history", "start", source, json!({})).await?;
    let (mut driver, _) = owner_for(pool, run, "restart-owner").await?;
    for _ in 0..6 {
        driver.tick().await?;
        if status(pool, run).await? == "success" {
            break;
        }
    }
    let current = owner::inspect(pool, "restart-history", run).await?;
    assert_eq!(current["status"], "success", "{current}");
    assert_eq!(current["execution"], 1);
    assert_eq!(current["outcomes"][0]["node"], "second");
    sqlx::query("INSERT INTO flow.hold (run_id, reason, since) VALUES ($1, 'paused', now())")
        .bind(run)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO flow.run_signal (command_id, run_id, execution, firing, attempt, claim_no, kind, stage, text, dedupe_key) VALUES ($1, $2, 0, 1, 0, 1, 'steer', 'first', 'prior', 'prior'), ($3, $2, 1, 1, 0, 1, 'steer', 'second', 'current', 'current'), ($4, $2, 1, 1, 0, 1, 'steer', 'second', 'current', 'current-2')")
        .bind(Uuid::new_v4()).bind(run).bind(Uuid::new_v4()).bind(Uuid::new_v4())
        .execute(pool).await?;
    let paused = owner::inspect(pool, "restart-history", run).await?;
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["recorded_steering_count"], 2);
    let prior = owner::inspect_execution(pool, "restart-history", run, Some(0)).await?;
    assert_eq!(prior["recorded_steering_count"], 1);
    assert_eq!(prior["paused"], false);
    assert_eq!(prior["current_execution"], 1);
    assert_eq!(prior["execution"], 0);
    assert_eq!(prior["outcomes"][0]["node"], "first");
    assert_eq!(prior["executions"][0]["records"], prior["next_seq"]);
    assert_eq!(prior["executions"][1]["records"], current["next_seq"]);
    assert!(
        owner::inspect_execution(pool, "other", run, Some(0))
            .await
            .is_err()
    );
    assert!(
        owner::inspect_execution(pool, "restart-history", run, Some(2))
            .await
            .is_err()
    );
    Ok(())
}
