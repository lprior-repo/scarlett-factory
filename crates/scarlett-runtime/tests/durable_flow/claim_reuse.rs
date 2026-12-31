use scarlett_runtime::flow::store::{
    steps, turn,
    types::{QueuedStep, Record, Repeat, Save, Scope},
    workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(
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
         FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 31
         ORDER BY instance DESC
         LIMIT 1",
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
    assert_eq!(release.scope, fresh.scope);
    assert!(fresh.instance > release.instance);
    assert_eq!(release.claim_no, 2);
    assert_eq!(fresh.claim_no, 1);
    assert!(workspaces::complete(pool, &fresh, Some("sandbox://fresh")).await?);

    assert!(!workspaces::complete(pool, &release, None).await?);
    assert!(!workspaces::complete(pool, &release, None).await?);

    let old = sqlx::query(
        "SELECT state, claim_no, sandbox_ref
         FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 31 AND instance = $2",
    )
    .bind(run_id)
    .bind(release.instance)
    .fetch_one(pool)
    .await?;
    assert_eq!(old.try_get::<String, _>("state")?, "released");
    assert_eq!(old.try_get::<i64, _>("claim_no")?, release.claim_no);
    assert!(old.try_get::<Option<String>, _>("sandbox_ref")?.is_none());

    let (state, machine, sandbox, until) = scope_state(pool, run_id).await?;
    assert_eq!(state, "held");
    assert_eq!(machine.as_deref(), Some("machine-b"));
    assert_eq!(sandbox.as_deref(), Some("sandbox://fresh"));
    assert!(until.is_none());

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

fn acquiring() -> Scope {
    Scope {
        id: 32,
        state: "acquiring".into(),
        sandbox_ref: None,
        queue: "sandbox".into(),
        machine: None,
    }
}

fn releasing(reference: &str) -> Scope {
    Scope {
        id: 32,
        state: "releasing".into(),
        sandbox_ref: Some(reference.into()),
        queue: "sandbox".into(),
        machine: Some("machine-a".into()),
    }
}

async fn save_scopes(pool: &PgPool, run_id: Uuid, scopes: Vec<Scope>) -> Result<(), sqlx::Error> {
    let lease = super::lease(pool, run_id, "claim-reuse-same-worker").await?;
    let save = Save {
        records: vec![Record {
            origin: "host".into(),
            body: "{\"event\":\"scope-change\"}".into(),
        }],
        scopes,
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    Ok(())
}

async fn claim(pool: &PgPool) -> Result<workspaces::ScopeClaim, sqlx::Error> {
    workspaces::claim(pool, "sandbox", "machine-a", "workspace-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_same_worker_claims_cannot_renew_or_complete_overlapping_visits()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool).await?;
    save_scopes(pool, run_id, vec![acquiring()]).await?;
    let first = claim(pool).await?;
    assert_eq!(first.claim_no, 1);
    assert!(workspaces::complete(pool, &first, Some("sandbox://old")).await?);

    save_scopes(pool, run_id, vec![releasing("sandbox://old"), acquiring()]).await?;
    let pending: Vec<(i32, String, i64)> = sqlx::query_as(
        "SELECT instance, state, claim_no FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 32 ORDER BY instance",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0], (first.instance, "releasing".into(), 1));
    assert!(pending[1].0 > first.instance);
    assert_eq!(pending[1].1, "acquiring");
    assert_eq!(pending[1].2, 0);

    let old = claim(pool).await?;
    let second = claim(pool).await?;
    assert_eq!(old.instance, first.instance);
    assert_eq!(old.claim_no, 2);
    assert_eq!(second.instance, pending[1].0);
    assert_eq!(second.scope, first.scope);
    assert_eq!(second.owner, first.owner);
    assert_eq!(second.machine, first.machine);
    assert_eq!(second.claim_no, first.claim_no);
    assert!(!workspaces::renew(pool, &first, 60_000).await?);
    assert!(!workspaces::complete(pool, &first, Some("sandbox://stale")).await?);
    assert!(!workspaces::complete(pool, &first, None).await?);
    assert!(workspaces::complete(pool, &second, Some("sandbox://new")).await?);
    assert!(workspaces::complete(pool, &old, None).await?);

    save_scopes(pool, run_id, vec![releasing("sandbox://new")]).await?;
    let fresh = claim(pool).await?;
    assert_eq!(fresh.instance, second.instance);
    assert_eq!(fresh.scope, old.scope);
    assert_eq!(fresh.owner, old.owner);
    assert_eq!(fresh.machine, old.machine);
    assert_eq!(fresh.claim_no, old.claim_no);
    assert_eq!(fresh.sandbox_ref.as_deref(), Some("sandbox://new"));
    assert!(!workspaces::renew(pool, &old, 60_000).await?);
    assert!(!workspaces::complete(pool, &old, None).await?);
    assert!(workspaces::complete(pool, &fresh, None).await?);

    let row = sqlx::query(
        "SELECT state, machine, claimed_by, sandbox_ref, claim_no, claim_until::text, instance
         FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 32
         ORDER BY instance DESC LIMIT 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "released");
    assert_eq!(
        row.try_get::<Option<String>, _>("machine")?.as_deref(),
        Some("machine-a")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("claimed_by")?.as_deref(),
        None
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("sandbox_ref")?.as_deref(),
        None
    );
    assert_eq!(row.try_get::<i64, _>("claim_no")?, fresh.claim_no);
    assert!(row.try_get::<Option<String>, _>("claim_until")?.is_none());
    assert_eq!(row.try_get::<i32, _>("instance")?, fresh.instance);
    let old_row = sqlx::query(
        "SELECT state, claim_no
         FROM flow.scope
         WHERE run_id = $1 AND execution = 0 AND scope = 32 AND instance = $2",
    )
    .bind(run_id)
    .bind(old.instance)
    .fetch_one(pool)
    .await?;
    assert_eq!(old_row.try_get::<String, _>("state")?, "released");
    assert_eq!(old_row.try_get::<i64, _>("claim_no")?, old.claim_no);
    Ok(())
}
