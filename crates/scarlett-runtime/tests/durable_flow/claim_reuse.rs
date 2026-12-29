use scarlett_runtime::flow::store::{
    runs, steps, turn,
    types::{QueuedStep, Record, Repeat, Save, Scope},
    workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    runs::start(
        pool,
        "claim-reuse-tests",
        "stale-release",
        "{}",
        1,
        "{}",
        None,
    )
    .await
}

async fn scope_state(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<(String, Option<String>, Option<String>, Option<String>), sqlx::Error> {
    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref, claim_until::text
         FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 31",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("state")?,
        row.try_get("machine")?,
        row.try_get("sandbox_ref")?,
        row.try_get("claim_until")?,
    ))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_release_completions_cannot_touch_reused_scope_or_signals() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool).await?;
    let lease = super::lease(pool, run_id, "claim-reuse-owner").await?;

    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"event\":\"scope-acquiring\"}".into(),
                }],
                scopes: vec![Scope {
                    id: 31,
                    state: "acquiring".into(),
                    sandbox_ref: None,
                    queue: "sandbox".into(),
                    machine: None,
                }],
                steps: vec![QueuedStep {
                    firing: 91,
                    attempt: 0,
                    queue: "cpu".into(),
                    body: "{\"work\":true}".into(),
                    machine: "machine-a".into(),
                    repeat: Repeat::Safe,
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let acquiring = workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &acquiring, Some("sandbox://first")).await?);

    let lease = super::lease(pool, run_id, "claim-reuse-owner").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"event\":\"scope-releasing\"}".into(),
                }],
                scopes: vec![Scope {
                    id: 31,
                    state: "releasing".into(),
                    sandbox_ref: Some("sandbox://first".into()),
                    queue: "sandbox".into(),
                    machine: Some("machine-a".into()),
                }],
                signals: vec![(91, 0, "cancel".into())],
                ..Save::default()
            },
        )
        .await?
    );

    let release = workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &release, None).await?);

    let lease = super::lease(pool, run_id, "claim-reuse-owner").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"event\":\"scope-reacquiring\"}".into(),
                }],
                scopes: vec![Scope {
                    id: 31,
                    state: "acquiring".into(),
                    sandbox_ref: None,
                    queue: "sandbox".into(),
                    machine: None,
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let fresh = workspaces::claim(pool, "sandbox", "machine-b", "workspace-b", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(fresh.claim_no, release.claim_no + 1);
    assert!(workspaces::complete(pool, &fresh, Some("sandbox://fresh")).await?);

    assert!(!workspaces::complete(pool, &release, None).await?);
    assert!(!workspaces::complete(pool, &release, None).await?);

    assert_eq!(scope_state(pool, run_id).await?.0, "held");
    assert_eq!(
        scope_state(pool, run_id).await?.1.as_deref(),
        Some("machine-b")
    );
    assert_eq!(
        scope_state(pool, run_id).await?.2.as_deref(),
        Some("sandbox://fresh")
    );
    assert!(scope_state(pool, run_id).await?.3.is_none());

    let step = steps::claim(pool, "cpu", "machine-a", "step-owner", 30_000).await?;
    assert!(step.is_none());
    let signal = sqlx::query_scalar::<_, Option<String>>(
        "SELECT signal FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 91 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(signal.as_deref(), Some("cancel"));
    Ok(())
}


#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_release_same_worker_cannot_ack_new_release() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool).await?;
    let lease = super::lease(pool, run_id, "claim-reuse-same-worker").await?;
    assert!(turn::save(pool, &lease, &Save { records: vec![Record { origin: "host".into(), body: "{\"event\":\"scope-acquiring\"}".into() }], scopes: vec![Scope { id: 32, state: "acquiring".into(), sandbox_ref: None, queue: "sandbox".into(), machine: None }], ..Save::default() }).await?);
    let first = workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000).await?.ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &first, Some("sandbox://old")).await?);
    let lease = super::lease(pool, run_id, "claim-reuse-same-worker").await?;
    assert!(turn::save(pool, &lease, &Save { records: vec![Record { origin: "host".into(), body: "{\"event\":\"scope-releasing\"}".into() }], scopes: vec![Scope { id: 32, state: "releasing".into(), sandbox_ref: Some("sandbox://old".into()), queue: "sandbox".into(), machine: Some("machine-a".into()) }], ..Save::default() }).await?);
    let old = workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000).await?.ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &old, None).await?);
    let lease = super::lease(pool, run_id, "claim-reuse-same-worker").await?;
    assert!(turn::save(pool, &lease, &Save { records: vec![Record { origin: "host".into(), body: "{\"event\":\"scope-reacquiring\"}".into() }], scopes: vec![Scope { id: 32, state: "acquiring".into(), sandbox_ref: None, queue: "sandbox".into(), machine: None }], ..Save::default() }).await?);
    let second = workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000).await?.ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &second, Some("sandbox://new")).await?);
    let lease = super::lease(pool, run_id, "claim-reuse-same-worker").await?;
    assert!(turn::save(pool, &lease, &Save { records: vec![Record { origin: "host".into(), body: "{\"event\":\"scope-releasing-again\"}".into() }], scopes: vec![Scope { id: 32, state: "releasing".into(), sandbox_ref: Some("sandbox://new".into()), queue: "sandbox".into(), machine: Some("machine-a".into()) }], ..Save::default() }).await?);
    let fresh = workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000).await?.ok_or(sqlx::Error::RowNotFound)?;
    assert!(old.claim_no < second.claim_no);
    assert!(second.claim_no < fresh.claim_no);
    assert!(!workspaces::complete(pool, &old, None).await?);
    assert!(workspaces::complete(pool, &fresh, None).await?);
    let row = sqlx::query("SELECT state, machine, claimed_by, sandbox_ref, claim_no, claim_until::text FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 32").bind(run_id).fetch_one(pool).await?;
    assert_eq!(row.try_get::<String, _>("state")?, "released");
    assert_eq!(row.try_get::<Option<String>, _>("machine")?.as_deref(), Some("machine-a"));
    assert_eq!(row.try_get::<Option<String>, _>("claimed_by")?.as_deref(), None);
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?.as_deref(), None);
    assert_eq!(row.try_get::<i64, _>("claim_no")?, fresh.claim_no as i64);
    assert!(row.try_get::<Option<String>, _>("claim_until")?.is_none());
    Ok(())
}
