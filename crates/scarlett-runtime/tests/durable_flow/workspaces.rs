use scarlett_runtime::flow::store::{shard, workspaces};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn seeded_scope(
    pool: &PgPool,
    key: &str,
    state: &str,
    machine: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let run_id = crate::seed_run(pool, "workspace-tests", key, "{}", 1, "{}", None).await?;
    seed_visit(pool, run_id, 1, state, machine).await?;
    Ok(run_id)
}

async fn seed_visit(
    pool: &PgPool,
    run_id: Uuid,
    instance: i32,
    state: &str,
    machine: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.scope
             (run_id, execution, scope, instance, shard, queue, state, machine, sandbox_ref)
         SELECT run_id, execution, 1, $2, shard, 'sandbox', $3, $4, $5
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(instance)
    .bind(state)
    .bind(machine)
    .bind(machine.map(|_| "sandbox://held"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn expire_claim(pool: &PgPool, claim: &workspaces::ScopeClaim) -> Result<(), sqlx::Error> {
    let result = sqlx::query(
        "UPDATE flow.scope SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4 AND claim_no = $5",
    )
    .bind(claim.run_id)
    .bind(claim.execution)
    .bind(claim.scope)
    .bind(claim.instance)
    .bind(claim.claim_no)
    .execute(pool)
    .await?;
    assert_eq!(result.rows_affected(), 1);
    Ok(())
}

async fn assert_outcome(
    pool: &PgPool,
    claim: &workspaces::ScopeClaim,
    sandbox: Option<&str>,
) -> Result<(), sqlx::Error> {
    let body: Vec<u8> =
        sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
            .bind(claim.run_id)
            .bind(format!(
                "scope:{}:{}:{}",
                claim.execution, claim.scope, claim.instance
            ))
            .fetch_one(pool)
            .await?;
    let actual: serde_json::Value = serde_json::from_str(&super::unpack(&body))
        .map_err(|error| sqlx::Error::Decode(error.into()))?;
    assert_eq!(
        actual,
        serde_json::json!({
            "state": if sandbox.is_some() { "acquired" } else { "failed" },
            "scope": claim.scope,
            "execution": claim.execution,
            "instance": claim.instance,
            "machine": claim.machine,
            "sandbox_ref": sandbox,
        })
    );
    Ok(())
}

async fn shard_owner(pool: &PgPool) -> Result<(), sqlx::Error> {
    let slot = shard::for_project("workspace-tests");
    let shard_id = shard::provision(pool, 1).await?[slot as usize];
    shard::claim(pool, shard_id, "workspace-shard-owner", &[1], 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    Ok(())
}

async fn scope_inbox_count(
    pool: &PgPool,
    run_id: Uuid,
    execution: i32,
    scope: i32,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key LIKE $2",
    )
    .bind(run_id)
    .bind(format!("scope:{execution}:{scope}:%"))
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore]
async fn concurrent_acquisition_has_one_winner_and_release_is_machine_fenced()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "concurrent", "acquiring", None).await?;
    let _shard = shard_owner(pool).await?;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let first_pool = pool.clone();
    let first_barrier = barrier.clone();
    let first = tokio::spawn(async move {
        first_barrier.wait().await;
        workspaces::claim(&first_pool, "sandbox", "machine-a", "worker-a", 30_000).await
    });
    let second_pool = pool.clone();
    let second_barrier = barrier.clone();
    let second = tokio::spawn(async move {
        second_barrier.wait().await;
        workspaces::claim(&second_pool, "sandbox", "machine-b", "worker-b", 30_000).await
    });
    let first = first
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
    let second = second
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
    let winner = match (first, second) {
        (Some(claim), None) | (None, Some(claim)) => claim,
        _ => {
            return Err(sqlx::Error::Protocol(
                "concurrent acquisition winner count".into(),
            ));
        }
    };
    assert_eq!(winner.run_id, run_id);
    assert!(workspaces::complete(pool, &winner, Some("sandbox://winner")).await?);
    sqlx::query(
        "UPDATE flow.scope SET state = 'releasing', claim_until = NULL
         WHERE run_id = $1 AND execution = 0 AND scope = 1 AND instance = $2",
    )
    .bind(run_id)
    .bind(winner.instance)
    .execute(pool)
    .await?;
    assert!(
        workspaces::claim(pool, "sandbox", "machine-other", "worker-other", 30_000)
            .await?
            .is_none()
    );
    let release = workspaces::claim(pool, "sandbox", &winner.machine, "release-worker", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &release, None).await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn acquisition_claim_is_persisted_and_not_shared() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "acquire", "acquiring", None).await?;
    let _shard = shard_owner(pool).await?;

    let claim = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.run_id, run_id);
    assert_eq!(claim.scope, 1);
    assert_eq!(claim.instance, 1);
    assert_eq!(claim.machine, "machine-a");
    assert_eq!(claim.owner, "worker-a");
    assert_eq!(claim.state, "acquiring");
    assert!(workspaces::current(pool, &claim).await?);
    assert!(workspaces::renew(pool, &claim, 30_000).await?);
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn expired_workspace_claim_can_be_taken_over_and_stale_worker_cannot_complete()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "expiry", "acquiring", None).await?;
    let _shard = shard_owner(pool).await?;
    let first = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    expire_claim(pool, &first).await?;
    assert!(!workspaces::current(pool, &first).await?);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    let second = workspaces::claim(pool, "sandbox", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(second.claim_no > first.claim_no);
    assert!(!workspaces::current(pool, &first).await?);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    assert!(workspaces::complete(pool, &second, Some("sandbox://fresh")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale-after")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1 AND instance = 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "held");
    assert_eq!(
        row.try_get::<Option<String>, _>("machine")?.as_deref(),
        Some("machine-a")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("sandbox_ref")?.as_deref(),
        Some("sandbox://fresh")
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn held_scope_is_pinned_to_its_machine() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "pin", "acquiring", None).await?;
    let _shard = shard_owner(pool).await?;
    let acquire = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &acquire, Some("sandbox://pinned")).await?);
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
            .await?
            .is_none()
    );
    let row = sqlx::query(
        "SELECT machine, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1 AND instance = 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("machine")?.as_deref(),
        Some("machine-a")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("sandbox_ref")?.as_deref(),
        Some("sandbox://pinned")
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn terminal_release_completes_only_on_the_pinned_machine() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "release", "releasing", Some("machine-a")).await?;
    let _shard = shard_owner(pool).await?;
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
            .await?
            .is_none()
    );
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    let pinned = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(pinned.sandbox_ref.as_deref(), Some("sandbox://held"));
    assert!(workspaces::complete(pool, &pinned, None).await?);
    assert!(!workspaces::complete(pool, &pinned, None).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    let row = sqlx::query(
        "SELECT state, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1 AND instance = 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "released");
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn marked_lost_machine_cannot_use_or_reclaim_a_workspace_lease() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "lost-lease", "acquiring", None).await?;
    shard_owner(pool).await?;
    let claim = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    sqlx::query("INSERT INTO flow.machine (machine, lost_at) VALUES ($1, clock_timestamp())")
        .bind(&claim.machine)
        .execute(pool)
        .await?;
    assert!(!workspaces::current(pool, &claim).await?);
    assert!(!workspaces::renew(pool, &claim, 30_000).await?);
    assert!(!workspaces::complete(pool, &claim, Some("sandbox://lost")).await?);
    expire_claim(pool, &claim).await?;
    assert!(
        workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
            .await?
            .is_none()
    );
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    let replacement = workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &replacement, Some("sandbox://live")).await?);
    assert_outcome(pool, &replacement, Some("sandbox://live")).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn fifth_expired_acquisition_fails_once_without_a_sixth_claim() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "acquire-limit", "acquiring", None).await?;
    shard_owner(pool).await?;
    for _ in 0..4 {
        let claim = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        expire_claim(pool, &claim).await?;
    }
    let last = workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::renew(pool, &last, 30_000).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    expire_claim(pool, &last).await?;
    for _ in 0..2 {
        assert!(
            workspaces::claim(pool, "sandbox", "machine-c", "worker-c", 30_000)
                .await?
                .is_none()
        );
    }
    assert!(!workspaces::complete(pool, &last, Some("sandbox://late")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    assert_outcome(pool, &last, None).await?;
    let failed: bool = sqlx::query_scalar(
        "SELECT state = 'failed' AND acquire_attempts = 5 AND claim_no = $2
                AND claimed_by IS NULL AND claim_until IS NULL AND sandbox_ref IS NULL
         FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 1 AND instance = 1",
    )
    .bind(run_id)
    .bind(last.claim_no)
    .fetch_one(pool)
    .await?;
    assert!(failed);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn explicit_failure_is_final_and_cannot_touch_the_next_visit() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "visit-fence", "acquiring", None).await?;
    shard_owner(pool).await?;
    let first = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &first, None).await?);
    assert_outcome(pool, &first, None).await?;
    assert!(
        workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
            .await?
            .is_none()
    );
    seed_visit(pool, run_id, 2, "acquiring", None).await?;
    let next = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(next.instance, first.instance + 1);
    assert_eq!(next.claim_no, first.claim_no);
    assert!(!workspaces::current(pool, &first).await?);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://old")).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    assert!(workspaces::current(pool, &next).await?);
    assert!(workspaces::complete(pool, &next, Some("sandbox://new")).await?);
    assert_outcome(pool, &next, Some("sandbox://new")).await?;
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 2);
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1 ORDER BY instance",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(states, ["failed", "held"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn overlapping_releases_only_claim_and_complete_one_visit_at_a_time()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "release-overlap", "releasing", Some("machine-a")).await?;
    shard_owner(pool).await?;
    seed_visit(pool, run_id, 2, "releasing", Some("machine-a")).await?;
    let first = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let second = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_ne!(first.instance, second.instance);
    assert_eq!(first.claim_no, second.claim_no);
    assert!(workspaces::complete(pool, &first, None).await?);
    assert!(!workspaces::current(pool, &first).await?);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    assert!(workspaces::current(pool, &second).await?);
    assert!(workspaces::complete(pool, &second, None).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn same_worker_machine_reacquisition_rejects_both_stale_outcomes() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "same-worker-machine-expiry", "acquiring", None).await?;
    let _shard = shard_owner(pool).await?;
    let first = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    expire_claim(pool, &first).await?;
    assert!(!workspaces::current(pool, &first).await?);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    let second = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(second.claim_no > first.claim_no);
    assert!(!workspaces::current(pool, &first).await?);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale-success")).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    assert!(workspaces::complete(pool, &second, Some("sandbox://fresh")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1 AND instance = 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "held");
    assert_eq!(
        row.try_get::<Option<String>, _>("machine")?.as_deref(),
        Some("machine-a")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("sandbox_ref")?.as_deref(),
        Some("sandbox://fresh")
    );
    Ok(())
}
