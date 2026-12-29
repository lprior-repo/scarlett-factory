use scarlett_runtime::flow::store::{runs, shard, workspaces};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn seeded_scope(
    pool: &PgPool,
    key: &str,
    state: &str,
    machine: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let run_id = runs::start(pool, "workspace-tests", key, "{}", 1, "{}", None).await?;
    let shard_id = shard::for_project("workspace-tests");
    sqlx::query(
        "INSERT INTO flow.scope (run_id, execution, scope, shard, queue, state, machine, sandbox_ref)
         VALUES ($1, 0, 1, $5, 'sandbox', $2, $3, $4)",
    )
    .bind(run_id)
    .bind(state)
    .bind(machine)
    .bind((machine.is_some()).then_some("sandbox://held"))
    .bind(shard_id)
    .execute(pool)
    .await?;
    Ok(run_id)
}

async fn shard_owner(pool: &PgPool) -> Result<(), sqlx::Error> {
    let shard_id = shard::for_project("workspace-tests");
    shard::claim(pool, shard_id, "workspace-shard-owner", &[1], 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    Ok(())
}
async fn claim_is_live(pool: &PgPool, run_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT claim_until > clock_timestamp() FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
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
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
    )
    .bind(run_id)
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
    assert_eq!(claim.machine, "machine-a");
    assert_eq!(claim.owner, "worker-a");
    assert_eq!(claim.state, "acquiring");
    assert!(claim_is_live(pool, run_id).await?);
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
    sqlx::query(
        "UPDATE flow.scope SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let second = workspaces::claim(pool, "sandbox", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(second.claim_no > first.claim_no);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    assert!(workspaces::complete(pool, &second, Some("sandbox://fresh")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale-after")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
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
    let row = sqlx::query("SELECT machine, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 1")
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
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "released");
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn same_worker_machine_reacquisition_rejects_both_stale_outcomes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seeded_scope(pool, "same-worker-machine-expiry", "acquiring", None).await?;
    let _shard = shard_owner(pool).await?;
    let first = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    sqlx::query(
        "UPDATE flow.scope SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let second = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(second.claim_no > first.claim_no);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale-success")).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 0);
    assert!(workspaces::complete(pool, &second, Some("sandbox://fresh")).await?);
    assert_eq!(scope_inbox_count(pool, run_id, 0, 1).await?, 1);
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 1",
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
