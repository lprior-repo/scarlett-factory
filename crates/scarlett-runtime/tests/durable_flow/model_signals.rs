use scarlett_runtime::flow::owner::{
    self, SignalKind, SignalMode, SignalOutcome, SignalRequest,
};
use scarlett_runtime::flow::steps::model::session::{self, Delivery, SteerCommand};
use scarlett_runtime::flow::store::types::{Repeat, StepClaim, StepKey};
use scarlett_runtime::flow::steps::model;
use scarlett_runtime::flow::store::{expiry, steps};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PROJECT: &str = "model-signals-project";
const NODE: &str = "writer";

fn job_body() -> String {
    serde_json::json!({
        "kind": "model",
        "node": NODE,
        "config": {"session": true, "prompt": "base prompt", "model": "auto"},
        "inputs": [],
        "generation": 0,
        "scope": 0,
        "workspace": null,
    })
    .to_string()
}

async fn model_step(pool: &PgPool, firing: i64) -> Result<StepKey, sqlx::Error> {
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{firing}");
    let run_id = crate::seed_run(pool, &project, &format!("run-{firing}"), "{\"nodes\":[]}", 1, "{}", None).await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         SELECT run_id, 0, $2, 1, shard, 'model', 'machine-a', 'safe', $3
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(firing)
    .bind(crate::pack(&job_body()))
    .execute(pool)
    .await?;
    Ok(StepKey { run_id, execution: 0, firing, attempt: 1 })
}

fn project_for(key: &StepKey) -> String {
    format!("{PROJECT}-{}", key.firing)
}

async fn claim_step(pool: &PgPool, owner_name: &str) -> Result<StepClaim, sqlx::Error> {
    steps::claim(pool, "model", "machine-a", owner_name, 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

fn steer_request(key: StepKey, claim_no: i64, dedupe_key: &str) -> SignalRequest {
    SignalRequest {
        command_id: Uuid::new_v4(),
        key,
        claim_no,
        kind: SignalKind::Steer,
        stage: Some(NODE.to_owned()),
        text: Some("steer text".to_owned()),
        dedupe_key: dedupe_key.to_owned(),
        mode: SignalMode::Cancel,
    }
}

fn interrupt_request(key: StepKey, claim_no: i64, mode: SignalMode) -> SignalRequest {
    SignalRequest {
        command_id: Uuid::new_v4(),
        key,
        claim_no,
        kind: SignalKind::Interrupt,
        stage: Some(NODE.to_owned()),
        text: None,
        dedupe_key: format!("interrupt-{}", Uuid::new_v4()),
        mode,
    }
}

async fn send_request(
    pool: &PgPool,
    key: &StepKey,
    request: &SignalRequest,
) -> Result<SignalOutcome, sqlx::Error> {
    owner::request_signal(pool, &project_for(key), request, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await
}

async fn signal_row(
    pool: &PgPool,
    command_id: Uuid,
) -> Result<(i64, Option<String>, bool, bool), sqlx::Error> {
    let row = sqlx::query(
        "SELECT claim_no,outcome,applied_at IS NOT NULL AS applied,acked_at IS NOT NULL AS acked
         FROM flow.run_signal WHERE command_id=$1",
    )
    .bind(command_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("claim_no")?,
        row.try_get("outcome")?,
        row.try_get("applied")?,
        row.try_get("acked")?,
    ))
}

/// Drains one steer exactly as the worker's `deliver_one` does: lock the row on
/// the full claim fence, apply it to the session, acknowledge in the same
/// transaction.
async fn deliver(pool: &PgPool, claim: &StepClaim, command_id: Uuid) -> Result<Delivery, sqlx::Error> {
    let pending = steps::pending_steer(pool, claim, steps::MAX_PENDING_STEER).await?;
    let Some(command) = pending.iter().find(|row| row.command_id == command_id) else {
        return Err(sqlx::Error::Protocol("steer not pending for this claim".into()));
    };
    let mut tx = pool.begin().await?;
    if !steps::lock_pending_steer(&mut tx, claim, command).await? {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol("steer lock refused".into()));
    }
    let delivery = session::apply_steer(
        &mut tx,
        &SteerCommand {
            command_id,
            key: claim.key,
            claim_no: claim.claim_no,
            node: command.node.clone(),
            dedupe_key: command.dedupe_key.clone(),
            text: command.text.clone(),
        },
    )
    .await?;
    assert!(steps::ack_steer(&mut tx, claim, command_id).await?);
    tx.commit().await?;
    Ok(delivery)
}

async fn expire_step(pool: &PgPool, key: &StepKey) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE flow.step SET claim_until=clock_timestamp()-interval '1 second'
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn accepted_steer_is_applied_and_acknowledged_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let key = model_step(pool, 9_101).await?;
    let claim = claim_step(pool, "owner-a").await?;
    assert_eq!(claim.key, key);
    let request = steer_request(key, claim.claim_no, "ack-once");
    assert!(matches!(send_request(pool, &key, &request).await?, SignalOutcome::Accepted));

    assert_eq!(deliver(pool, &claim, request.command_id).await?, Delivery::Applied);
    assert_eq!(
        signal_row(pool, request.command_id).await?,
        (claim.claim_no, Some("applied".to_owned()), true, true)
    );
    assert!(steps::pending_steer(pool, &claim, 8).await?.is_empty());

    // Replaying the recorded delivery is a duplicate, never a second effect.
    let mut tx = pool.begin().await?;
    let replay = session::apply_steer(
        &mut tx,
        &SteerCommand {
            command_id: request.command_id,
            key,
            claim_no: claim.claim_no,
            node: NODE.to_owned(),
            dedupe_key: request.dedupe_key.clone(),
            text: request.text.clone().ok_or_else(|| {
                sqlx::Error::Protocol("steer request has no text".into())
            })?,
        },
    )
    .await?;
    tx.rollback().await?;
    assert_eq!(replay, Delivery::Duplicate);

    // The applied steer is folded into exactly one session turn.
    let turn = session::open_turn(pool, key, claim.claim_no, NODE, "base prompt").await?;
    assert!(turn.input.contains("steer text"));
    let consumed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.model_turn_steer WHERE command_id=$1",
    )
    .bind(request.command_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(consumed, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_claimant_cannot_read_lock_or_acknowledge_a_steer() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let key = model_step(pool, 9_102).await?;
    let stale = claim_step(pool, "owner-stale").await?;
    let request = steer_request(key, stale.claim_no, "stale-fence");
    assert!(matches!(send_request(pool, &key, &request).await?, SignalOutcome::Accepted));

    // The worker died: the attempt is re-queued and claimed by someone else.
    expire_step(pool, &key).await?;
    let pending = steps::pending_steer(pool, &stale, 8).await?;
    let command = pending.first().ok_or_else(|| sqlx::Error::Protocol("pending steer missing".into()))?;
    let mut tx = pool.begin().await?;
    assert!(!steps::lock_pending_steer(&mut tx, &stale, command).await?);
    tx.rollback().await?;
    expiry::sweep(pool, 100).await?;
    let live = claim_step(pool, "owner-live").await?;
    assert!(live.claim_no > stale.claim_no);

    // Claim time re-addressed the unresolved row; the dead claimant sees nothing.
    assert_eq!(signal_row(pool, request.command_id).await?.0, live.claim_no);
    assert!(steps::pending_steer(pool, &stale, 8).await?.is_empty());
    let pending = steps::pending_steer(pool, &live, 8).await?;
    let command = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("steer was not recovered".into()))?;

    let mut tx = pool.begin().await?;
    assert!(!steps::lock_pending_steer(&mut tx, &stale, command).await?);
    assert!(!steps::ack_steer(&mut tx, &stale, request.command_id).await?);
    tx.rollback().await?;
    assert_eq!(signal_row(pool, request.command_id).await?.3, false);

    assert_eq!(deliver(pool, &live, request.command_id).await?, Delivery::Applied);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn restart_reclaims_pending_steer_without_rebilling_it() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let key = model_step(pool, 9_103).await?;
    let crashed = claim_step(pool, "owner-crashed").await?;
    let request = steer_request(key, crashed.claim_no, "restart-steer");
    assert!(matches!(send_request(pool, &key, &request).await?, SignalOutcome::Accepted));

    // No delivery happened before the crash; expiry re-queues the same attempt.
    expire_step(pool, &key).await?;
    expiry::sweep(pool, 100).await?;
    let restarted = claim_step(pool, "owner-restarted").await?;
    assert!(restarted.claim_no > crashed.claim_no);
    assert!(restarted.repeat == Repeat::Safe);

    assert_eq!(deliver(pool, &restarted, request.command_id).await?, Delivery::Applied);
    let turn = session::open_turn(pool, key, restarted.claim_no, NODE, "base prompt").await?;
    assert!(turn.input.contains("steer text"));

    // Reopening the frozen turn after another restart cannot apply it twice.
    let again = session::open_turn(pool, key, restarted.claim_no, NODE, "base prompt").await?;
    assert_eq!(again.seq, turn.seq);
    assert_eq!(again.input, turn.input);
    let consumed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.model_turn_steer WHERE command_id=$1",
    )
    .bind(request.command_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(consumed, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancellation_resolves_undelivered_steer_as_stale() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let key = model_step(pool, 9_104).await?;
    let claim = claim_step(pool, "owner-cancel").await?;
    let request = steer_request(key, claim.claim_no, "cancel-steer");
    assert!(matches!(send_request(pool, &key, &request).await?, SignalOutcome::Accepted));

    let cancel = interrupt_request(key, claim.claim_no, SignalMode::Cancel);
    assert!(matches!(send_request(pool, &key, &cancel).await?, SignalOutcome::Accepted));
    let pending = owner::pending_interrupts(pool, &claim, 8).await?;
    let cancel = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("cancel was not pending".into()))?;
    assert!(owner::apply_interrupt(pool, &claim, cancel).await?);
    assert!(steps::acknowledge_cancel(pool, &claim).await?);
    steps::ack_finished_steer(pool, key).await?;

    assert_eq!(
        signal_row(pool, request.command_id).await?,
        (claim.claim_no, Some("stale".to_owned()), true, true)
    );
    assert!(steps::pending_steer(pool, &claim, 8).await?.is_empty());
    // A terminal acknowledgement is not a delivery: no turn consumed the text.
    let consumed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.model_turn_steer WHERE command_id=$1",
    )
    .bind(request.command_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(consumed, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn interrupt_cancel_and_kill_fence_the_exact_claim() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let key = model_step(pool, 9_105).await?;
    let stale = claim_step(pool, "owner-first").await?;
    let cancel = interrupt_request(key, stale.claim_no, SignalMode::Cancel);
    assert!(matches!(send_request(pool, &key, &cancel).await?, SignalOutcome::Accepted));

    // Attempt-scoped read: a re-claim still sees the interrupt, but only the
    // claimant holding the fence may write the step signal.
    expire_step(pool, &key).await?;
    expiry::sweep(pool, 100).await?;
    let live = claim_step(pool, "owner-second").await?;
    let pending = owner::pending_interrupts(pool, &live, 8).await?;
    assert_eq!(pending.len(), 1);
    let command = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("interrupt was not pending".into()))?;
    assert_eq!(command.command_id, cancel.command_id);

    assert!(!owner::apply_interrupt(pool, &stale, command).await?);
    assert_eq!(signal_row(pool, cancel.command_id).await?.3, false);

    assert!(owner::apply_interrupt(pool, &live, command).await?);
    let signal: Option<String> = sqlx::query_scalar(
        "SELECT signal FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(pool)
    .await?;
    assert_eq!(signal.as_deref(), Some("cancel"));
    assert_eq!(
        signal_row(pool, cancel.command_id).await?,
        (stale.claim_no, Some("applied".to_owned()), true, true)
    );
    // A kill interrupt addresses the same durable row shape and mode.
    let kill_key = model_step(pool, 9_106).await?;
    let kill_claim = claim_step(pool, "owner-kill").await?;
    let kill = interrupt_request(kill_key, kill_claim.claim_no, SignalMode::Kill);
    assert!(matches!(send_request(pool, &kill_key, &kill).await?, SignalOutcome::Accepted));
    let pending = owner::pending_interrupts(pool, &kill_claim, 8).await?;
    let command = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("kill was not pending".into()))?;
    assert_eq!(command.mode, SignalMode::Kill);
    assert!(owner::apply_interrupt(pool, &kill_claim, command).await?);
    assert_eq!(steps::renew(pool, &kill_claim, 30_000).await?.as_deref(), Some("kill"));
    assert!(steps::acknowledge_kill(pool, &kill_claim).await?);
    owner::ack_finished_interrupts(pool, kill_key).await?;
    Ok(())
}
