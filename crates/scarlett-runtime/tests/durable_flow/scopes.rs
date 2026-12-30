use scarlett_runtime::flow::store::{
    runs, schema, turn,
    types::{Record, Save, Scope},
    workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "scope-tests", key, "{}", 1, "{}", None).await
}

fn acquire(id: i32) -> Scope {
    Scope {
        id,
        queue: "sandbox".into(),
        state: "acquiring".into(),
        machine: None,
        sandbox_ref: None,
    }
}

fn release(id: i32, sandbox: &str) -> Scope {
    Scope {
        id,
        queue: "sandbox".into(),
        state: "releasing".into(),
        machine: Some("machine-a".into()),
        sandbox_ref: Some(sandbox.into()),
    }
}

async fn transition(pool: &PgPool, run_id: Uuid, scopes: Vec<Scope>) -> Result<bool, sqlx::Error> {
    let lease = super::lease(pool, run_id, "scope-worker").await?;
    turn::save(
        pool,
        &lease,
        &Save {
            records: vec![Record {
                origin: "engine".into(),
                body: "{\"event\":\"scope_transition\"}".into(),
            }],
            scopes,
            ..Save::default()
        },
    )
    .await
}

async fn scope_row(
    pool: &PgPool,
    run_id: Uuid,
    execution: i32,
    scope: i32,
) -> Result<(i32, String, String, Option<String>, Option<String>), sqlx::Error> {
    let row = sqlx::query("SELECT instance, state, queue, machine, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = $2 AND scope = $3 ORDER BY instance DESC LIMIT 1")
        .bind(run_id).bind(execution).bind(scope).fetch_one(pool).await?;
    Ok((
        row.try_get("instance")?,
        row.try_get("state")?,
        row.try_get("queue")?,
        row.try_get("machine")?,
        row.try_get("sandbox_ref")?,
    ))
}

#[tokio::test]
#[ignore]
async fn scope_is_held_only_after_workspace_completion() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "persisted").await?;
    let lease = super::lease(pool, run_id, "scope-worker").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"event\":\"scope_acquiring\"}".into()
                }],
                scopes: vec![Scope {
                    id: 4,
                    queue: "sandbox".into(),
                    state: "acquiring".into(),
                    machine: None,
                    sandbox_ref: None
                }],
                ..Save::default()
            }
        )
        .await?
    );
    assert_eq!(
        scope_row(pool, run_id, lease.execution, 4).await?,
        (1, "acquiring".into(), "sandbox".into(), None, None)
    );
    let claim = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &claim, Some("sandbox://exact-value")).await?);
    assert_eq!(
        scope_row(pool, run_id, 0, 4).await?.4.as_deref(),
        Some("sandbox://exact-value")
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn failed_scope_transition_rolls_back_all_scope_changes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "rollback").await?;
    let lease = super::lease(pool, run_id, "scope-worker").await?;
    let initial = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"event\":\"scope_acquiring\"}".into(),
        }],
        scopes: vec![Scope {
            id: 7,
            queue: "sandbox".into(),
            state: "acquiring".into(),
            machine: None,
            sandbox_ref: None,
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &initial).await?);
    let refreshed = super::lease(pool, run_id, "scope-worker").await?;
    let invalid = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"event\":\"scope_acquiring\"}".into(),
        }],
        scopes: vec![Scope {
            id: 7,
            queue: "sandbox".into(),
            state: "held".into(),
            machine: Some("machine-a".into()),
            sandbox_ref: Some("sandbox://after".into()),
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &refreshed, &invalid).await.is_err());
    assert_eq!(
        scope_row(pool, run_id, 0, 7).await?,
        (1, "acquiring".into(), "sandbox".into(), None, None)
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn scope_updates_are_isolated_by_execution() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "execution-isolation").await?;
    sqlx::query("INSERT INTO flow.scope (run_id, shard, execution, scope, queue, state, machine, sandbox_ref) SELECT $1, shard, 1, 12, 'sandbox', 'held', 'machine-one', 'sandbox://execution-one' FROM flow.run WHERE run_id = $1").bind(run_id).execute(pool).await?;
    let lease = super::lease(pool, run_id, "scope-worker").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"event\":\"scope_acquiring\"}".into()
                }],
                scopes: vec![Scope {
                    id: 12,
                    queue: "sandbox".into(),
                    state: "acquiring".into(),
                    machine: None,
                    sandbox_ref: None
                }],
                ..Save::default()
            }
        )
        .await?
    );
    assert_eq!(
        scope_row(pool, run_id, 1, 12).await?.4.as_deref(),
        Some("sandbox://execution-one")
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn terminal_scope_becomes_releasing_then_workspace_completion_releases_it()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "terminal-release").await?;
    let lease = super::lease(pool, run_id, "scope-worker").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"event\":\"scope_acquiring\"}".into()
                }],
                scopes: vec![Scope {
                    id: 15,
                    queue: "sandbox".into(),
                    state: "acquiring".into(),
                    machine: None,
                    sandbox_ref: None
                }],
                ..Save::default()
            }
        )
        .await?
    );
    let refreshed = super::lease(pool, run_id, "scope-worker").await?;
    let acquiring = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &acquiring, Some("sandbox://terminal")).await?);
    let terminal = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"event\":\"scope_releasing\"}".into(),
        }],
        applied: vec![1, 2],
        finish: Some(("success".into(), "{\"ok\":true}".into())),
        ..Save::default()
    };
    assert!(turn::save(pool, &refreshed, &terminal).await?);
    assert_eq!(scope_row(pool, run_id, 0, 15).await?.1, "releasing");
    let releasing = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &releasing, None).await?);
    assert_eq!(scope_row(pool, run_id, 0, 15).await?.1, "released");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn upgrade_preserves_held_scope_and_allows_same_turn_reentry() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "legacy-visit").await?;
    sqlx::raw_sql(
        "ALTER TABLE flow.scope DROP COLUMN instance, DROP COLUMN acquire_attempts;
         ALTER TABLE flow.scope ADD PRIMARY KEY (run_id, execution, scope);
         ALTER TABLE flow.shard DROP COLUMN slot, DROP COLUMN engine_version,
             DROP CONSTRAINT shard_nonnegative;
         ALTER TABLE flow.shard ADD CONSTRAINT shard_shard_check CHECK (shard >= 0 AND shard < 64);
         DROP TABLE flow.machine;",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.scope
             (run_id, shard, execution, scope, queue, state, machine, sandbox_ref, claim_no)
         SELECT run_id, shard, execution, 17, 'sandbox', 'held', 'machine-a', 'legacy', 9
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;

    schema::install(pool).await?;
    let seen: bool = sqlx::query_scalar(
        "INSERT INTO flow.machine (machine) VALUES ('machine-a')
         RETURNING seen_at IS NOT NULL AND lost_at IS NULL",
    )
    .fetch_one(pool)
    .await?;
    assert!(seen);
    sqlx::query("INSERT INTO flow.shard (shard, slot, engine_version) VALUES (64, 0, 2)")
        .execute(pool)
        .await?;
    assert!(transition(pool, run_id, vec![release(17, "legacy"), acquire(17)]).await?);
    schema::install(pool).await?;

    let duplicate = sqlx::query(
        "INSERT INTO flow.shard (shard, slot, engine_version) VALUES (65, 0, 2)
         ON CONFLICT (slot, engine_version) DO NOTHING",
    )
    .execute(pool)
    .await?;
    assert_eq!(duplicate.rows_affected(), 0);
    let visits: Vec<(i32, String, i64, i32, Option<String>)> = sqlx::query_as(
        "SELECT instance, state, claim_no, acquire_attempts, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 17 ORDER BY instance",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        visits,
        vec![
            (1, "releasing".into(), 9, 0, Some("legacy".into())),
            (2, "acquiring".into(), 0, 0, None),
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_scope_claim_cannot_complete_new_instance() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "stale-instance").await?;
    assert!(transition(pool, run_id, vec![acquire(18)]).await?);
    let first = workspaces::claim(pool, "sandbox", "machine-a", "owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &first, Some("sandbox-a")).await?);
    assert!(transition(pool, run_id, vec![release(18, "sandbox-a")]).await?);
    let releasing = workspaces::claim(pool, "sandbox", "machine-a", "owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;

    assert!(transition(pool, run_id, vec![acquire(18)]).await?);
    let second = workspaces::claim(pool, "sandbox", "machine-a", "owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(second.instance, first.instance + 1);
    assert_eq!(second.claim_no, first.claim_no);
    assert!(!workspaces::renew(pool, &first, 30_000).await?);
    assert!(!workspaces::complete(pool, &first, Some("stale")).await?);
    assert!(workspaces::complete(pool, &second, Some("sandbox-b")).await?);

    assert!(transition(pool, run_id, vec![release(18, "sandbox-a")]).await.is_err());
    assert_eq!(scope_row(pool, run_id, 0, 18).await?.1, "held");
    assert!(transition(pool, run_id, vec![release(18, "sandbox-b")]).await?);
    let next_release = workspaces::claim(pool, "sandbox", "machine-a", "owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(next_release.instance, second.instance);
    assert_eq!(next_release.claim_no, releasing.claim_no);
    assert!(workspaces::complete(pool, &releasing, None).await?);
    assert_eq!(
        scope_row(pool, run_id, 0, 18).await?,
        (
            second.instance,
            "releasing".into(),
            "sandbox".into(),
            Some("machine-a".into()),
            Some("sandbox-b".into()),
        )
    );
    assert!(workspaces::complete(pool, &next_release, None).await?);
    let released: Vec<i32> = sqlx::query_scalar(
        "SELECT instance FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 18 AND state = 'released'
         ORDER BY instance",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(released, vec![first.instance, second.instance]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn released_scope_reacquires_same_id_with_fresh_workspace_claim() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "same-id-reacquire").await?;
    assert!(transition(pool, run_id, vec![acquire(21)]).await?);
    let claim = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &claim, Some("sandbox://first")).await?);
    assert!(transition(pool, run_id, vec![release(21, "sandbox://first")]).await?);
    let releasing = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(releasing.claim_no, claim.claim_no + 1);
    assert!(workspaces::complete(pool, &releasing, None).await?);
    assert!(transition(pool, run_id, vec![acquire(21)]).await?);
    let reacquired = workspaces::claim(pool, "sandbox", "machine-b", "workspace-owner-2", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(reacquired.instance, claim.instance + 1);
    assert_eq!(reacquired.sandbox_ref, None);
    assert!(workspaces::complete(pool, &reacquired, Some("sandbox://second")).await?);
    let visits: Vec<(i32, String, Option<String>)> = sqlx::query_as(
        "SELECT instance, state, sandbox_ref FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 21 ORDER BY instance",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        visits,
        vec![
            (claim.instance, "released".into(), None),
            (reacquired.instance, "held".into(), Some("sandbox://second".into())),
        ]
    );
    Ok(())
}
