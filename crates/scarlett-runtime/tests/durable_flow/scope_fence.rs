use scarlett_runtime::flow::store::{
    turn,
    types::{Record, Save, Scope},
    workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn pending_inbox(pool: &PgPool, run_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox
         WHERE run_id = $1 AND applied_at IS NULL
         ORDER BY inbox_id LIMIT 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_pinned_release_fences_stale_worker_before_and_after_replacement()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, "scope-fence", "pinned-release", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "scope-owner").await?;
    let start_inbox = pending_inbox(pool, run_id).await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                applied: vec![start_inbox],
                scopes: vec![Scope {
                    id: 4,
                    queue: "sandbox".into(),
                    state: "acquiring".into(),
                    machine: None,
                    sandbox_ref: None,
                }],
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"scope\":\"acquire\"}".into(),
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let acquire = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert!(workspaces::complete(pool, &acquire, Some("sandbox://pinned")).await?);

    let refreshed = super::lease(pool, run_id, "scope-owner").await?;
    let inbox_id = pending_inbox(pool, run_id).await?;
    assert!(
        turn::save(
            pool,
            &refreshed,
            &Save {
                applied: vec![inbox_id],
                scopes: vec![Scope {
                    id: 4,
                    queue: "sandbox".into(),
                    state: "releasing".into(),
                    machine: Some("machine-a".into()),
                    sandbox_ref: Some("sandbox://pinned".into()),
                }],
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"scope\":\"release\"}".into(),
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let release = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(release.sandbox_ref.as_deref(), Some("sandbox://pinned"));
    assert_eq!(release.instance, acquire.instance);
    assert!(workspaces::current(pool, &release).await?);
    sqlx::query(
        "UPDATE flow.scope SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4",
    )
    .bind(run_id)
    .bind(release.execution)
    .bind(release.scope)
    .bind(release.instance)
    .execute(pool)
    .await?;

    assert!(!workspaces::current(pool, &release).await?);
    assert!(!workspaces::renew(pool, &release, 30_000).await?);
    assert!(!workspaces::complete(pool, &release, None).await?);
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "worker-b", 30_000)
            .await?
            .is_none()
    );

    let replacement = workspaces::claim(pool, "sandbox", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(replacement.claim_no, release.claim_no + 1);
    assert_eq!(replacement.instance, release.instance);
    assert!(workspaces::renew(pool, &replacement, 30_000).await?);
    assert_eq!(replacement.machine, "machine-a");
    assert!(!workspaces::current(pool, &release).await?);
    assert!(!workspaces::renew(pool, &release, 30_000).await?);
    assert!(!workspaces::complete(pool, &release, None).await?);
    assert!(workspaces::complete(pool, &replacement, None).await?);
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "worker-c", 30_000)
            .await?
            .is_none()
    );

    let row = sqlx::query(
        "SELECT state, machine, sandbox_ref, claimed_by
         FROM flow.scope WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4",
    )
    .bind(run_id)
    .bind(release.execution)
    .bind(release.scope)
    .bind(release.instance)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "released");
    assert_eq!(
        row.try_get::<Option<String>, _>("machine")?.as_deref(),
        Some("machine-a")
    );
    assert_eq!(row.try_get::<Option<String>, _>("sandbox_ref")?, None);
    assert_eq!(row.try_get::<Option<String>, _>("claimed_by")?, None);
    let claim_until_is_null: bool = sqlx::query_scalar(
        "SELECT claim_until IS NULL FROM flow.scope
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4",
    )
    .bind(run_id)
    .bind(release.execution)
    .bind(release.scope)
    .bind(release.instance)
    .fetch_one(pool)
    .await?;
    assert!(claim_until_is_null);
    let inbox_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(inbox_count, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn acquiring_claim_cannot_resurrect_terminal_run_or_enqueue_answer() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "scope-fence-terminal",
        "late-acquire",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let lease = super::lease(pool, run_id, "scope-owner").await?;
    let start_inbox = pending_inbox(pool, run_id).await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                applied: vec![start_inbox],
                scopes: vec![Scope {
                    id: 9,
                    queue: "sandbox".into(),
                    state: "acquiring".into(),
                    machine: None,
                    sandbox_ref: None,
                }],
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"scope\":\"acquire\"}".into(),
                }],
                ..Save::default()
            },
        )
        .await?
    );
    let claim = workspaces::claim(pool, "sandbox", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;

    let terminal_lease = super::lease(pool, run_id, "scope-owner").await?;
    assert!(
        turn::save(
            pool,
            &terminal_lease,
            &Save {
                finish: Some(("success".into(), "{\"ok\":true}".into())),
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"terminal\":true}".into(),
                }],
                ..Save::default()
            },
        )
        .await?
    );
    assert!(!workspaces::current(pool, &claim).await?);
    assert!(!workspaces::renew(pool, &claim, 30_000).await?);
    assert!(!workspaces::complete(pool, &claim, Some("sandbox://late")).await?);
    assert!(
        workspaces::claim(pool, "sandbox", "machine-a", "worker-b", 30_000)
            .await?
            .is_none()
    );

    let scope = sqlx::query(
        "SELECT state, machine, sandbox_ref, claimed_by
         FROM flow.scope WHERE run_id = $1 AND execution = 0 AND scope = 9 AND instance = $2",
    )
    .bind(run_id)
    .bind(claim.instance)
    .fetch_one(pool)
    .await?;
    assert_eq!(scope.try_get::<String, _>("state")?, "released");
    assert_eq!(scope.try_get::<Option<String>, _>("machine")?, None);
    assert_eq!(scope.try_get::<Option<String>, _>("sandbox_ref")?, None);
    assert_eq!(scope.try_get::<Option<String>, _>("claimed_by")?, None);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT claim_until IS NULL FROM flow.scope
             WHERE run_id = $1 AND execution = 0 AND scope = 9 AND instance = $2",
        )
        .bind(run_id)
        .bind(claim.instance)
        .fetch_one(pool)
        .await?
    );
    let late_inbox: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'scope:%'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(late_inbox, 0);
    Ok(())
}
