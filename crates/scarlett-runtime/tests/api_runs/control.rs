use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::control::{
    Actor, Applied, Command, ControlError, ControlKind, ControlStore, ResultKind, RunId, Scope,
    Status,
};
use scarlett_runtime::api_runs::pg_control::PgControlStore;
use scarlett_runtime::api_runs::{self, Parent, Start, start};
use scarlett_runtime::flow::owner::{Owner, Restarted, StandardPolicy, restart};
use scarlett_runtime::flow::store::{
    self, shard as shard_store, turn,
    types::{Lease, Record, Save},
};
use sqlx::PgPool;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::Barrier;
use ulid::Ulid;
use uuid::Uuid;

#[path = "control/early_answer.rs"]
mod early_answer;

#[path = "control/projection_incremental.rs"]
mod projection_incremental;

#[path = "control/typed_answer.rs"]
mod typed_answer;

#[path = "control/prestart_pause.rs"]
mod prestart_pause;

#[path = "control/live_targets.rs"]
mod live_targets;

const GATED: &str = "finish: done\nnodes:\n  gate:\n    step: ask\n    config: {question: 'Continue?'}\n    next: done\n  done:\n    step: noop\n    config: {}\n";

fn gated(key: &str, title: &str) -> Start {
    let mut body = request(key, title);
    body.source = GATED.to_owned();
    body
}

async fn running(
    pool: &PgPool,
    store: &PgControlStore,
    scope: &Scope,
    key: &str,
) -> Result<(Uuid, Owner<StandardPolicy>), Box<dyn std::error::Error>> {
    let created = start(pool, &crate::support::scope("demo")?, gated(key, key)).await?;
    must_apply(store, scope, created.id, Command::Start { resume: false }).await;
    let mut owner = Owner::new(
        pool.clone(),
        format!("control-{key}"),
        "test".to_owned(),
        StandardPolicy::default(),
    );
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(created.id)
        .fetch_one(pool)
        .await?;
    assert!(owner.claim(shard).await?);
    for _ in 0..40 {
        owner.tick().await?;
        let run = store.get(scope, &id(created.id)?).await?;
        if !run.questions.is_empty() {
            return Ok((created.id, owner));
        }
    }
    Err("run never reached its gate".into())
}

async fn holds(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.hold WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn cancels(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'external:cancel:%'",
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

async fn simultaneous(
    store: &PgControlStore,
    scope: &Scope,
    run: Uuid,
    first: Command,
    second: Command,
) -> Result<[Result<Applied, ControlError>; 2], Box<dyn std::error::Error>> {
    let barrier = Arc::new(Barrier::new(3));
    let mut tasks = Vec::new();
    for command in [first, second] {
        let store = store.clone();
        let scope = scope.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            apply(&store, &scope, run, command).await
        }));
    }
    barrier.wait().await;
    let second = tasks.pop().expect("two commands").await?;
    let first = tasks.pop().expect("two commands").await?;
    Ok([first, second])
}

async fn lease(pool: &PgPool, run: Uuid, owner: &str) -> Result<Lease, sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second'
         WHERE shard = $1",
    )
    .bind(shard_id)
    .execute(pool)
    .await?;
    let version: i32 = sqlx::query_scalar("SELECT engine_version FROM flow.shard WHERE shard = $1")
        .bind(shard_id)
        .fetch_one(pool)
        .await?;
    let claimed = shard_store::claim(pool, shard_id, owner, &[version], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard unavailable".into()))?;
    store::runs::view(pool, &claimed, run)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))
}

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

async fn pending_controls(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM flow.run_control WHERE run_id = $1 AND acknowledged_at IS NULL",
    )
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
            &Actor::worker(id(root.id)?),
            Command::Start { resume: false },
            None,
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
async fn approved_unstarted_child_can_still_be_cancelled() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let (_root, child) = approval_child(&pool, &api_scope, &scope, &store).await?;
    must_apply(&store, &scope, child, Command::Approve).await;
    assert_eq!(status(&pool, child).await?, "running");
    let applied = must_apply(&store, &scope, child, Command::Cancel).await;
    assert_eq!(applied.result, ResultKind::Completed);
    assert_eq!(
        applied.run.status,
        Status::Failed {
            reason: Some("cancelled".to_owned()),
        }
    );
    assert_eq!(status(&pool, child).await?, "cancelled");
    assert_eq!(holds(&pool, child).await?, 0);
    assert_eq!(cancels(&pool, child).await?, 0);
    Ok(())
}

#[tokio::test]
async fn overlapping_pause_and_unpause_serialize_on_the_run_row() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, mut owner) = running(&pool, &store, &scope, "pause-race").await?;
    let [paused, unpaused] =
        simultaneous(&store, &scope, run, Command::Pause, Command::Unpause).await?;
    assert!(paused.is_ok(), "pause was rejected: {paused:?}");
    assert!(
        matches!(unpaused, Ok(_) | Err(ControlError::Conflict { .. })),
        "unpause must either precede or observe the pending pause: {unpaused:?}"
    );
    assert_eq!(pending_controls(&pool, run).await?, 1);
    assert_eq!(holds(&pool, run).await?, 0);
    assert_eq!(
        store.get(&scope, &id(run)?).await?.pending_control,
        Some(ControlKind::Pause)
    );
    owner.tick().await?;
    assert_eq!(pending_controls(&pool, run).await?, 0);
    assert_eq!(holds(&pool, run).await?, 1);
    assert!(matches!(
        store.get(&scope, &id(run)?).await?.status,
        Status::Paused { .. }
    ));
    let resumed = must_apply(&store, &scope, run, Command::Unpause).await;
    assert_eq!(resumed.result, ResultKind::Accepted);
    assert_eq!(resumed.run.pending_control, Some(ControlKind::Unpause));
    owner.tick().await?;
    assert_eq!(holds(&pool, run).await?, 0);
    assert_eq!(pending_controls(&pool, run).await?, 0);
    assert!(!matches!(
        store.get(&scope, &id(run)?).await?.status,
        Status::Paused { .. }
    ));
    assert_eq!(status(&pool, run).await?, "running");
    Ok(())
}

#[tokio::test]
async fn pause_racing_engine_finish_never_resurrects_a_terminal_run() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, _owner) = running(&pool, &store, &scope, "finish-race").await?;
    let barrier = Arc::new(Barrier::new(3));
    let lease = Arc::new(lease(&pool, run, "control-finish-race").await?);
    let pause = {
        let store = store.clone();
        let scope = scope.clone();
        let barrier = barrier.clone();
        tokio::spawn(async move {
            barrier.wait().await;
            apply(&store, &scope, run, Command::Pause).await
        })
    };
    let finish = {
        let pool = pool.clone();
        let lease = lease.clone();
        let barrier = barrier.clone();
        tokio::spawn(async move {
            barrier.wait().await;
            let save = Save {
                records: vec![Record { origin: "engine".to_owned(), body: "{}".to_owned() }],
                finish: Some(("success".to_owned(), "null".to_owned())),
                ..Save::default()
            };
            turn::save(&pool, &lease, &save).await
        })
    };
    barrier.wait().await;
    let paused = pause.await?;
    let saved = finish.await??;
    assert!(saved, "the engine finish must be durable");
    assert_eq!(status(&pool, run).await?, "success");
    match &paused {
        Ok(_) | Err(ControlError::Conflict { .. }) => {}
        Err(other) => return Err(other.clone().into()),
    }
    assert!(matches!(
        store.get(&scope, &id(run)?).await?.status,
        Status::Succeeded
    ));
    let paused_holds: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.hold WHERE run_id = $1 AND reason = 'paused'",
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(paused_holds, 0);
    assert_eq!(pending_controls(&pool, run).await?, 0);
    assert!(matches!(
        apply(&store, &scope, run, Command::Unpause).await,
        Err(ControlError::Conflict { .. })
    ));
    assert!(matches!(
        apply(&store, &scope, run, Command::Pause).await,
        Err(ControlError::Conflict { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn cancel_before_start_is_final_across_restart() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &api_scope, request("a", "Cancelled")).await?;
    let applied = must_apply(&store, &scope, created.id, Command::Cancel).await;
    assert_eq!(applied.result, ResultKind::Completed);
    assert_eq!(status(&pool, created.id).await?, "cancelled");
    assert_eq!(holds(&pool, created.id).await?, 0);
    assert!(matches!(
        apply(&store, &scope, created.id, Command::Start { resume: false }).await,
        Err(ControlError::Conflict { .. })
    ));
    match restart(&pool, "demo", created.id).await? {
        Restarted::Settled(state) => assert_eq!(state, "cancelled"),
        other => return Err(format!("cancelled run restarted: {other:?}").into()),
    }
    assert_eq!(status(&pool, created.id).await?, "cancelled");
    Ok(())
}

#[tokio::test]
async fn cancel_while_paused_before_start_discards_the_run() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let created = start(&pool, &api_scope, request("a", "Paused")).await?;
    must_apply(&store, &scope, created.id, Command::Start { resume: false }).await;
    sqlx::query("INSERT INTO flow.hold (run_id, reason, since) VALUES ($1, 'paused', now())")
        .bind(created.id)
        .execute(&pool)
        .await?;
    assert!(matches!(
        store.get(&scope, &id(created.id)?).await?.status,
        Status::Paused { .. }
    ));
    let applied = must_apply(&store, &scope, created.id, Command::Cancel).await;
    assert_eq!(applied.result, ResultKind::Completed);
    assert_eq!(
        applied.run.status,
        Status::Failed {
            reason: Some("cancelled".to_owned()),
        }
    );
    assert_eq!(status(&pool, created.id).await?, "cancelled");
    assert_eq!(holds(&pool, created.id).await?, 0);
    assert_eq!(cancels(&pool, created.id).await?, 0);
    match restart(&pool, "demo", created.id).await? {
        Restarted::Settled(state) => assert_eq!(state, "cancelled"),
        other => return Err(format!("cancelled run restarted: {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn cancel_of_a_started_paused_run_is_carried_out_by_the_engine() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, mut owner) = running(&pool, &store, &scope, "paused-cancel").await?;
    must_apply(&store, &scope, run, Command::Pause).await;
    owner.tick().await?;
    assert_eq!(holds(&pool, run).await?, 1);
    let applied = must_apply(&store, &scope, run, Command::Cancel).await;
    assert_eq!(applied.result, ResultKind::Accepted);
    assert_eq!(applied.run.pending_control, Some(ControlKind::Cancel));
    assert_eq!(status(&pool, run).await?, "running");
    for _ in 0..40 {
        owner.tick().await?;
        if status(&pool, run).await? != "running" {
            break;
        }
    }
    assert_eq!(status(&pool, run).await?, "cancelled");
    assert!(matches!(
        store.get(&scope, &id(run)?).await?.status,
        Status::Failed {
            reason: Some(reason)
        } if reason == "cancelled"
    ));
    Ok(())
}

#[tokio::test]
async fn requested_cancel_is_visible_and_idempotent() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, _owner) = running(&pool, &store, &scope, "pending-cancel").await?;
    assert_eq!(store.get(&scope, &id(run)?).await?.pending_control, None);
    let first = must_apply(&store, &scope, run, Command::Cancel).await;
    assert_eq!(first.result, ResultKind::Accepted);
    assert_eq!(first.run.pending_control, Some(ControlKind::Cancel));
    assert_eq!(
        store.get(&scope, &id(run)?).await?.pending_control,
        Some(ControlKind::Cancel)
    );
    let second = must_apply(&store, &scope, run, Command::Cancel).await;
    assert_eq!(second.result, ResultKind::Accepted);
    assert_eq!(second.run.pending_control, Some(ControlKind::Cancel));
    assert_eq!(cancels(&pool, run).await?, 1);
    assert!(matches!(
        apply(&store, &scope, run, Command::Pause).await,
        Err(ControlError::Conflict { .. })
    ));
    assert!(matches!(
        apply(&store, &scope, run, Command::Unpause).await,
        Err(ControlError::Conflict { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn pausing_twice_places_one_hold_and_needs_one_resume() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, mut owner) = running(&pool, &store, &scope, "double-pause").await?;
    let paused = must_apply(&store, &scope, run, Command::Pause).await;
    assert_eq!(paused.result, ResultKind::Accepted);
    assert_eq!(paused.run.pending_control, Some(ControlKind::Pause));
    assert_eq!(holds(&pool, run).await?, 0);
    assert_eq!(
        must_apply(&store, &scope, run, Command::Pause).await.result,
        ResultKind::Accepted
    );
    owner.tick().await?;
    assert_eq!(holds(&pool, run).await?, 1);
    assert_eq!(pending_controls(&pool, run).await?, 0);
    let resumed = must_apply(&store, &scope, run, Command::Unpause).await;
    assert_eq!(resumed.result, ResultKind::Accepted);
    assert_eq!(resumed.run.pending_control, Some(ControlKind::Unpause));
    assert_eq!(holds(&pool, run).await?, 1);
    owner.tick().await?;
    assert!(!matches!(
        store.get(&scope, &id(run)?).await?.status,
        Status::Paused { .. }
    ));
    assert_eq!(holds(&pool, run).await?, 0);
    Ok(())
}

#[tokio::test]
async fn pending_pause_survives_owner_restart() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, owner) = running(&pool, &store, &scope, "pause-restart").await?;
    must_apply(&store, &scope, run, Command::Pause).await;
    assert_eq!(holds(&pool, run).await?, 0);
    drop(owner);
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&pool)
        .await?;
    sqlx::query(
        "UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second' WHERE shard = $1",
    )
    .bind(shard)
    .execute(&pool)
    .await?;
    let mut replacement = Owner::new(
        pool.clone(),
        "control-pause-restart-replacement".to_owned(),
        "test".to_owned(),
        StandardPolicy::default(),
    );
    assert!(replacement.claim(shard).await?);
    assert_eq!(holds(&pool, run).await?, 0);
    replacement.tick().await?;
    assert_eq!(holds(&pool, run).await?, 1);
    assert_eq!(pending_controls(&pool, run).await?, 0);
    assert!(matches!(
        store.get(&scope, &id(run)?).await?.status,
        Status::Paused { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn run_tools_worker_controls_runs_only_inside_its_project() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let first = start(&pool, &api_scope, request("worker-a", "Worker A")).await?;
    let second = start(&pool, &api_scope, request("worker-b", "Worker B")).await?;
    let worker = Actor::run_tools_worker(id(first.id)?);
    let applied = store
        .apply(
            &scope,
            &id(second.id)?,
            &worker,
            Command::Start { resume: false },
            None,
        )
        .await?;
    assert_eq!(applied.run.status, Status::Runnable);
    let cancelled = store
        .apply(&scope, &id(second.id)?, &worker, Command::Cancel, None)
        .await?;
    assert_eq!(cancelled.result, ResultKind::Completed);
    assert_eq!(status(&pool, second.id).await?, "cancelled");
    let foreign = Scope::new("acme", "other")?;
    assert!(matches!(
        store
            .apply(
                &foreign,
                &id(second.id)?,
                &worker,
                Command::Start { resume: true },
                None,
            )
            .await,
        Err(ControlError::NotFound)
    ));
    let ordinary = Actor::worker(id(first.id)?);
    assert!(matches!(
        store
            .apply(&scope, &id(first.id)?, &ordinary, Command::Cancel, None,)
            .await,
        Ok(_)
    ));
    let unrelated = start(&pool, &api_scope, request("worker-c", "Worker C")).await?;
    assert!(matches!(
        store
            .apply(&scope, &id(unrelated.id)?, &ordinary, Command::Cancel, None)
            .await,
        Err(ControlError::NotFound)
    ));
    assert!(matches!(
        store
            .apply(&scope, &id(first.id)?, &worker, Command::Pause, None)
            .await,
        Err(ControlError::UserRequired)
    ));
    Ok(())
}

#[tokio::test]
async fn intervention_report_counts_release_and_manual_retry_not_automatic_retry() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ('demo', 1000) ON CONFLICT (project_id) DO NOTHING").execute(&pool).await?;
    let mut body = request("audit-retry", "Audit retry");
    body.source = "finish: check\nnodes:\n  check:\n    step: model\n    config: {prompt: one}\n    budget: {timeout: 5m}\n    retry: {attempts: 2, initial: 1m, max: 2m}\n".to_owned();
    let source = start(&pool, &api_scope, body).await?;
    must_apply(&store, &scope, source.id, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind("demo").bind(source.id).fetch_one(&pool).await?;
    let policy = StandardPolicy { model_cost: 50, ..StandardPolicy::default() };
    let mut driver = Owner::new(pool.clone(), "audit-owner".into(), "test".into(), policy);
    assert!(driver.claim(shard).await?);
    for _ in 0..8 { driver.tick().await?; }
    let first = store::steps::claim(&pool, "model", "test", "audit-worker", 30_000).await?
        .ok_or("first attempt not queued")?;
    let failure = scarlett_runtime::flow::steps::failure("model_failed");
    let receipt = scarlett_runtime::flow::steps::results::finish(first.key, failure)?;
    assert!(store::steps::complete(&pool, &first, &receipt).await?);
    for _ in 0..8 { driver.tick().await?; }
    let expired = sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp() WHERE run_id=$1 AND kind='retry'")
        .bind(source.id).execute(&pool).await?;
    assert_eq!(expired.rows_affected(), 1);
    for _ in 0..8 { driver.tick().await?; }
    let second = store::steps::claim(&pool, "model", "test", "audit-worker", 30_000).await?
        .ok_or("retry attempt not queued")?;
    assert_eq!(first.key.run_id, source.id);
    assert_eq!(second.key.run_id, source.id);
    assert_eq!(second.key.firing, first.key.firing);
    assert_eq!(second.key.attempt, 2);
    assert_eq!(scarlett_runtime::flow::owner::inspect(&pool, "demo", source.id).await?["human_intervention_count"], 1);
    finish(&pool, source.id, "failed").await?;
    must_apply(&store, &scope, source.id, Command::Retry { new_id: id(api_runs::ulid_to_uuid(Ulid::new()))? }).await;
    assert_eq!(scarlett_runtime::flow::owner::inspect(&pool, "demo", source.id).await?["human_intervention_count"], 2);
    assert!(matches!(scarlett_runtime::flow::owner::inspect(&pool, "other", source.id).await, Err(sqlx::Error::RowNotFound)));
    Ok(())
}

#[tokio::test]
async fn retry_copies_spec_and_marks_retry_ancestry() -> TestResult {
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
    assert_eq!(applied.run.superseded_by, None);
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
async fn concurrent_retries_with_distinct_ids_both_succeed() -> TestResult {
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
    let mut retried = Vec::new();
    for task in tasks {
        match task.await? {
            Ok(applied) => retried.push(applied.inserted.expect("inserted run").id),
            Err(other) => return Err(other.into()),
        }
    }
    retried.sort();
    let mut expected = vec![id(first)?, id(second)?];
    expected.sort();
    assert_eq!(retried, expected);
    let children: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs WHERE retried_from = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(children, 2);
    let claimed: Option<Uuid> =
        sqlx::query_scalar("SELECT superseded_by FROM public.scarlett_api_runs WHERE run_id = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(claimed, None);
    Ok(())
}

#[tokio::test]
async fn freeform_answer_round_trips_through_gate_control() -> TestResult {
    let pool = pool().await?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, mut owner) = running(&pool, &store, &scope, "text-answer").await?;
    let question = store.get(&scope, &id(run)?).await?.questions.remove(0);
    let text = "Ship the reviewed change — café\nKeep the release notes.";
    let applied = apply(
        &store,
        &scope,
        run,
        Command::Answer {
            question: question.id,
            answer: scarlett_runtime::api_runs::control::Answer::Text(text.to_owned()),
        },
    ).await?;
    assert_eq!(applied.result, ResultKind::Answered);
    assert!(store.get(&scope, &id(run)?).await?.questions.is_empty());
    for _ in 0..40 {
        owner.tick().await?;
        if status(&pool, run).await? == "success" {
            break;
        }
    }
    assert_eq!(status(&pool, run).await?, "success");
    let report = scarlett_runtime::flow::owner::inspect(&pool, "demo", run).await?;
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    let gate = outcomes.iter().find(|item| item["node"] == "gate").ok_or("missing gate")?;
    assert_eq!(gate["output"], serde_json::json!(text));
    Ok(())
}

#[tokio::test]
async fn cancelling_a_pending_question_refuses_its_answer() -> TestResult {
    let pool = pool().await?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let (run, _owner) = running(&pool, &store, &scope, "cancel-question").await?;
    let question = store.get(&scope, &id(run)?).await?.questions.remove(0);
    must_apply(&store, &scope, run, Command::Cancel).await;
    assert!(apply(&store, &scope, run, Command::Answer {
        question: question.id,
        answer: scarlett_runtime::api_runs::control::Answer::Text("too late".to_owned()),
    }).await.is_err());
    let answers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'external:answer:%'",
    ).bind(run).fetch_one(&pool).await?;
    assert_eq!(answers, 0);
    Ok(())
}

#[tokio::test]
async fn retrying_twice_with_the_same_new_id_conflicts() -> TestResult {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    let store = PgControlStore::new(pool.clone());
    let source = start(&pool, &api_scope, request("source", "Source")).await?;
    finish(&pool, source.id, "success").await?;
    let new_id = api_runs::ulid_to_uuid(Ulid::new());
    must_apply(
        &store,
        &scope,
        source.id,
        Command::Retry {
            new_id: id(new_id)?,
        },
    )
    .await;
    assert!(matches!(
        apply(
            &store,
            &scope,
            source.id,
            Command::Retry {
                new_id: id(new_id)?,
            },
        )
        .await,
        Err(ControlError::Conflict { .. })
    ));
    let children: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs WHERE retried_from = $1")
            .bind(source.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(children, 1);
    Ok(())
}
