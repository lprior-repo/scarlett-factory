use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::control::{
    Actor, Applied, Command, ControlError, ControlKind, ControlStore, RunId, Scope, Status,
};
use scarlett_runtime::api_runs::pg_control::PgControlStore;
use scarlett_runtime::api_runs::{self, Parent, start};
use sqlx::PgPool;
use std::str::FromStr;
use ulid::Ulid;
use uuid::Uuid;

fn user() -> Actor {
    Actor::User("user-1".to_owned())
}

fn id(run: Uuid) -> Result<RunId, ControlError> {
    RunId::from_str(&api_runs::uuid_to_ulid(run).to_string())
}

async fn apply(
    store: &PgControlStore,
    scope: &Scope,
    run: Uuid,
    command: Command,
) -> Result<Applied, ControlError> {
    store.apply(scope, &id(run)?, &user(), command, None).await
}

async fn must_apply(store: &PgControlStore, scope: &Scope, run: Uuid, command: Command) -> Applied {
    apply(store, scope, run, command)
        .await
        .expect("control applies")
}

async fn finish(pool: &PgPool, run: Uuid, status: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE flow.run SET status = $2, finished_at = clock_timestamp() WHERE run_id = $1",
    )
    .bind(run)
    .bind(status)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn status(pool: &PgPool, run: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn created_runs_are_submitted_until_started() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &api_scope, request("a", "First")).await?;
    assert_eq!(
        store.get(&scope, &id(created.id)?).await?.status,
        Status::Submitted
    );
    assert_eq!(
        must_apply(&store, &scope, created.id, Command::Start { resume: false },)
            .await
            .run
            .status,
        Status::Runnable
    );
    let holds: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.hold WHERE run_id = $1")
        .bind(created.id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(holds, 0);
    Ok(())
}

#[tokio::test]
async fn alias_decodes_on_the_control_path() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let mut body = request("a", "Aliased");
    body.alias = Some("friendly".to_owned());
    let created = start(&pool, &api_scope, body).await?;
    let run = store.get(&scope, &id(created.id)?).await?;
    assert_eq!(run.title, "Aliased");
    assert_eq!(run.status, Status::Submitted);
    Ok(())
}

#[tokio::test]
async fn cancellation_fences_actual_execution_not_next_seq() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &api_scope, request("a", "Live")).await?;
    must_apply(&store, &scope, created.id, Command::Start { resume: false }).await;
    sqlx::query("UPDATE flow.run SET execution = 1, next_seq = 7 WHERE run_id = $1")
        .bind(created.id)
        .execute(&pool)
        .await?;
    let run = store.get(&scope, &id(created.id)?).await?;
    assert_eq!(run.revision, 7);
    let applied = must_apply(&store, &scope, created.id, Command::Cancel).await;
    assert_eq!(applied.run.pending_control, Some(ControlKind::Cancel));
    let cancellations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'external:cancel:1'",
    )
    .bind(created.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cancellations, 1);
    Ok(())
}

#[tokio::test]
async fn submitted_cancel_discards_before_execution() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &api_scope, request("a", "Discarded")).await?;
    let applied = must_apply(&store, &scope, created.id, Command::Cancel).await;
    assert_eq!(
        applied.run.status,
        Status::Failed {
            reason: Some("cancelled".to_owned()),
        }
    );
    assert_eq!(status(&pool, created.id).await?, "cancelled");
    Ok(())
}

async fn approval_child(
    pool: &PgPool,
    api_scope: &api_runs::Scope,
    scope: &Scope,
    store: &PgControlStore,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let root = start(pool, api_scope, request("root", "Root")).await?;
    must_apply(store, scope, root.id, Command::Start { resume: false }).await;
    let mut body = request("child", "Child");
    body.parent = Some(Parent::Ulid(root.ulid()));
    let child = start(pool, api_scope, body).await?;
    let applied = store
        .apply(
            scope,
            &id(child.id)?,
            &Actor::Worker {
                run_id: id(root.id)?,
            },
            Command::Start { resume: false },
        )
        .await?;
    assert_eq!(applied.run.status, Status::PendingApproval);
    Ok((root.id, child.id))
}

#[tokio::test]
async fn deny_trims_reason_and_commits_terminal_state() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let (_root, child) = approval_child(&pool, &api_scope, &scope, &store).await?;
    let applied = must_apply(
        &store,
        &scope,
        child,
        Command::Deny {
            reason: Some("  not safe to run  ".to_owned()),
        },
    )
    .await;
    assert_eq!(
        applied.run.status,
        Status::Failed {
            reason: Some("approval_denied".to_owned()),
        }
    );
    assert_eq!(
        applied.run.failure_reason.as_deref(),
        Some("not safe to run")
    );
    assert_eq!(status(&pool, child).await?, "failed");
    let holds: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.hold WHERE run_id = $1")
        .bind(child)
        .fetch_one(&pool)
        .await?;
    assert_eq!(holds, 0);
    assert!(matches!(
        apply(&store, &scope, child, Command::Deny { reason: None },).await,
        Err(ControlError::Conflict { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn deny_defaults_an_empty_reason() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let (_root, child) = approval_child(&pool, &api_scope, &scope, &store).await?;
    let applied = must_apply(
        &store,
        &scope,
        child,
        Command::Deny {
            reason: Some("   ".to_owned()),
        },
    )
    .await;
    assert_eq!(
        applied.run.failure_reason.as_deref(),
        Some("Not approved for execution")
    );
    Ok(())
}

#[tokio::test]
async fn approval_held_child_can_be_cancelled() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let (_root, child) = approval_child(&pool, &api_scope, &scope, &store).await?;
    let applied = must_apply(&store, &scope, child, Command::Cancel).await;
    assert_eq!(
        applied.run.status,
        Status::Failed {
            reason: Some("cancelled".to_owned()),
        }
    );
    assert_eq!(status(&pool, child).await?, "cancelled");
    Ok(())
}

#[tokio::test]
async fn retry_copies_spec_and_claims_source_atomically() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let mut body = request("source", "Source");
    body.alias = Some("source-alias".to_owned());
    let source = start(&pool, &api_scope, body).await?;
    finish(&pool, source.id, "failed").await?;
    let new_ulid = Ulid::new();
    let new_id = api_runs::ulid_to_uuid(new_ulid);
    let applied = must_apply(
        &store,
        &scope,
        source.id,
        Command::Retry {
            new_id: id(new_id)?,
        },
    )
    .await;
    let inserted = applied.inserted.expect("retry inserts a run");
    assert_eq!(inserted.id, id(new_id)?);
    assert_eq!(inserted.retried_from, Some(id(source.id)?));
    assert_eq!(inserted.status, Status::Runnable);
    assert_eq!(applied.run.superseded_by, Some(id(new_id)?));
    let queued: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'start' AND applied_at IS NULL)",
    )
    .bind(new_id)
    .fetch_one(&pool)
    .await?;
    assert!(queued);
    let copied = api_runs::get(&pool, &api_scope, new_id).await?;
    assert_eq!(copied.alias, None);
    assert_eq!(copied.title, source.title);
    assert_eq!(copied.source, source.source);
    Ok(())
}

#[tokio::test]
async fn concurrent_retry_has_exactly_one_winner() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let source = start(&pool, &api_scope, request("source", "Source")).await?;
    finish(&pool, source.id, "success").await?;
    let first = api_runs::ulid_to_uuid(Ulid::new());
    let second = api_runs::ulid_to_uuid(Ulid::new());
    let mut tasks = Vec::new();
    for new_id in [first, second] {
        let store = store.clone();
        let scope = scope.clone();
        tasks.push(tokio::spawn(async move {
            apply(
                &store,
                &scope,
                source.id,
                Command::Retry {
                    new_id: id(new_id)?,
                },
            )
            .await
        }));
    }
    let mut winners = Vec::new();
    let mut conflicts = 0;
    for task in tasks {
        match task.await? {
            Ok(applied) => winners.push(applied.inserted.expect("inserted run").id),
            Err(ControlError::Conflict { .. }) => conflicts += 1,
            Err(other) => return Err(other.into()),
        }
    }
    assert_eq!(conflicts, 1);
    assert_eq!(winners.len(), 1);
    let winner = &winners[0];
    let children: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs WHERE retried_from = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(children, 1);
    let claimed: Option<Uuid> =
        sqlx::query_scalar("SELECT superseded_by FROM public.scarlett_api_runs WHERE run_id = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        claimed.map(|run| api_runs::uuid_to_ulid(run).to_string()),
        Some(winner.as_str().to_owned())
    );
    Ok(())
}
