use scarlett_runtime::flow::store::{
    runs, turn,
    types::{Record, Save, Scope},
    workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "scope-tests", key, "{}", 1, "{}", None).await
}

async fn scope_row(
    pool: &PgPool,
    run_id: Uuid,
    execution: i32,
    scope: i32,
) -> Result<(String, String, Option<String>, Option<String>), sqlx::Error> {
    let row = sqlx::query("SELECT state, queue, machine, sandbox_ref FROM flow.scope WHERE run_id = $1 AND execution = $2 AND scope = $3")
        .bind(run_id).bind(execution).bind(scope).fetch_one(pool).await?;
    Ok((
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
        ("acquiring".into(), "sandbox".into(), None, None)
    );
    let claim = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &claim, Some("sandbox://exact-value")).await?);
    assert_eq!(
        scope_row(pool, run_id, 0, 4).await?.3.as_deref(),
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
        ("acquiring".into(), "sandbox".into(), None, None)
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
        scope_row(pool, run_id, 1, 12).await?.3.as_deref(),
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
    assert_eq!(scope_row(pool, run_id, 0, 15).await?.0, "releasing");
    let releasing = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &releasing, None).await?);
    assert_eq!(scope_row(pool, run_id, 0, 15).await?.0, "released");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn released_scope_reacquires_same_id_with_fresh_workspace_claim() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "same-id-reacquire").await?;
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
                    id: 21,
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
    let claim = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let first = claim.claim_no;
    assert!(workspaces::complete(pool, &claim, Some("sandbox://first")).await?);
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
                    id: 21,
                    queue: "sandbox".into(),
                    state: "releasing".into(),
                    machine: Some("machine-a".into()),
                    sandbox_ref: Some("sandbox://first".into())
                }],
                ..Save::default()
            }
        )
        .await?
    );
    let release = workspaces::claim(pool, "sandbox", "machine-a", "workspace-owner", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(release.claim_no > first);
    assert!(workspaces::complete(pool, &release, None).await?);
    let refreshed = super::lease(pool, run_id, "scope-worker").await?;
    assert!(
        turn::save(
            pool,
            &refreshed,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"event\":\"scope_acquiring\"}".into()
                }],
                scopes: vec![Scope {
                    id: 21,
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
    let reacquired = workspaces::claim(pool, "sandbox", "machine-b", "workspace-owner-2", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(reacquired.claim_no > release.claim_no);
    assert_eq!(reacquired.sandbox_ref, None);
    assert!(workspaces::complete(pool, &reacquired, Some("sandbox://second")).await?);
    assert_eq!(
        scope_row(pool, run_id, 0, 21).await?.3.as_deref(),
        Some("sandbox://second")
    );
    Ok(())
}
