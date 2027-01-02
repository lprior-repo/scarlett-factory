use scarlett_runtime::flow::store::{
    inbox,
    types::{Lease, QueuedStep, Record, Repeat, Save},
    writer::{Receipt, Writer},
};
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    start_for(pool, "pressure", key).await
}

async fn start_for(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, "{}", 1, "{\"input\":1}", None).await
}

async fn leased(pool: &PgPool, run_id: Uuid) -> Result<Lease, sqlx::Error> {
    super::lease(pool, run_id, "pressure-owner").await
}

async fn pending_id(pool: &PgPool, lease: &Lease) -> Result<i64, sqlx::Error> {
    inbox::pending(pool, lease)
        .await?
        .first()
        .map(|message| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing start inbox".into()))
}

fn save(message: i64, body: &str) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        ..Save::default()
    }
}

fn paid_save(message: i64, body: &str) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        steps: vec![QueuedStep {
            firing: 9,
            attempt: 0,
            queue: "cpu".into(),
            body: "{\"effect\":true}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        reserve: 3,
        ..Save::default()
    }
}

async fn next_seq(pool: &PgPool, run_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query("SELECT next_seq FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?
        .try_get("next_seq")
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn tiny_writer_commits_distinct_runs_and_rejects_duplicate_sequence()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 20, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind("pressure")
        .execute(pool)
        .await?;
    let run_a = start(pool, "pressure-a").await?;
    let run_b = start(pool, "pressure-b").await?;
    let lease_a = leased(pool, run_a).await?;
    let lease_b = leased(pool, run_b).await?;
    let message_a = pending_id(pool, &lease_a).await?;
    let message_b = pending_id(pool, &lease_b).await?;
    let duplicate_lease = Lease {
        shard: lease_a.shard,
        run_id: lease_a.run_id,
        execution: lease_a.execution,
        next_seq: lease_a.next_seq,
        lease_no: lease_a.lease_no,
        owner: lease_a.owner.clone(),
        digest: lease_a.digest.clone(),
        version: lease_a.version,
    };
    let (writer, handle) = Writer::spawn(pool.clone(), 2);
    let first = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            writer.submit(lease_a, save(message_a, "{\"run\":\"a\"}")),
            writer.submit(lease_b, save(message_b, "{\"run\":\"b\"}")),
        )
    })
    .await
    .map_err(|_| sqlx::Error::Protocol("pressure submissions timed out".into()))?;
    assert_eq!(first.0?, Receipt::Saved);
    assert_eq!(first.1?, Receipt::Saved);
    let duplicate = tokio::time::timeout(
        Duration::from_secs(2),
        writer.submit(duplicate_lease, save(message_a, "{\"duplicate\":true}")),
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("duplicate submission timed out".into()))??;
    assert_eq!(duplicate, Receipt::Stale);
    assert_eq!(next_seq(pool, run_a).await?, 1);
    assert_eq!(next_seq(pool, run_b).await?, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_a)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_b)
            .fetch_one(pool)
            .await?,
        1
    );
    drop(writer);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .map_err(|_| sqlx::Error::Protocol("writer shutdown timed out".into()))?
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn dropped_paid_receipt_does_not_duplicate_effect_or_spend() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 20, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind("pressure-paid")
        .execute(pool)
        .await?;
    let run = start_for(pool, "pressure-paid", "paid").await?;
    let lease = super::lease(pool, run, "pressure-paid-owner").await?;
    let message = pending_id(pool, &lease).await?;
    let retained = super::lease(pool, run, "pressure-paid-owner").await?;
    let (writer, handle) = Writer::spawn(pool.clone(), 2);
    let mut request = Box::pin(writer.submit(lease, paid_save(message, "{\"paid\":true}")));
    let pending = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(matches!(
            request.as_mut().poll(cx),
            std::task::Poll::Pending
        ))
    })
    .await;
    assert!(pending);
    drop(request);
    let duplicate = tokio::time::timeout(
        Duration::from_secs(2),
        writer.submit(retained, paid_save(message, "{\"paid-again\":true}")),
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("paid duplicate timed out".into()))??;
    assert_eq!(duplicate, Receipt::Stale);
    assert_eq!(next_seq(pool, run).await?, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind("pressure-paid")
            .fetch_one(pool)
            .await?,
        3
    );
    drop(writer);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .map_err(|_| sqlx::Error::Protocol("writer shutdown timed out".into()))?
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancelled_receipt_does_not_strand_sibling_or_duplicate_effect() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 20, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind("pressure-cancel")
        .execute(pool)
        .await?;
    let run_a = start_for(pool, "pressure-cancel", "a").await?;
    let run_b = start_for(pool, "pressure-cancel", "b").await?;
    let lease_a = super::lease(pool, run_a, "pressure-cancel-owner").await?;
    let replay_lease = super::lease(pool, run_a, "pressure-cancel-owner").await?;
    let lease_b = super::lease(pool, run_b, "pressure-cancel-owner").await?;
    let message_a = pending_id(pool, &lease_a).await?;
    let message_b = pending_id(pool, &lease_b).await?;
    let (writer, handle) = Writer::spawn(pool.clone(), 2);
    let mut cancelled = Box::pin(writer.submit(lease_a, save(message_a, "{\"run\":\"a\"}")));
    let pending = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(matches!(
            cancelled.as_mut().poll(cx),
            std::task::Poll::Pending
        ))
    })
    .await;
    assert!(pending);
    drop(cancelled);
    let sibling = writer.submit(lease_b, save(message_b, "{\"run\":\"b\"}"));
    let sibling = tokio::time::timeout(Duration::from_secs(2), sibling)
        .await
        .map_err(|_| sqlx::Error::Protocol("sibling submission timed out".into()))??;
    assert_eq!(sibling, Receipt::Saved);
    let replay = tokio::time::timeout(
        Duration::from_secs(2),
        writer.submit(replay_lease, save(message_a, "{\"run\":\"a-again\"}")),
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("cancelled lease resubmission timed out".into()))??;
    assert_eq!(replay, Receipt::Stale);
    assert_eq!(next_seq(pool, run_a).await?, 1);
    assert_eq!(next_seq(pool, run_b).await?, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_a)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_b)
            .fetch_one(pool)
            .await?,
        1
    );
    drop(writer);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .map_err(|_| sqlx::Error::Protocol("writer shutdown timed out".into()))?
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn dropped_receipt_still_commits_once_and_expires_lease() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 20, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind("pressure-drop")
        .execute(pool)
        .await?;
    let run_a = start(pool, "pressure-drop-a").await?;
    let run_b = start(pool, "pressure-drop-b").await?;
    let lease_a = leased(pool, run_a).await?;
    let lease_b = leased(pool, run_b).await?;
    let message_a = pending_id(pool, &lease_a).await?;
    let message_b = pending_id(pool, &lease_b).await?;
    let shard = lease_a.shard;
    let (writer, handle) = Writer::spawn(pool.clone(), 2);
    let mut first = Box::pin(writer.submit(lease_a, save(message_a, "{\"run\":\"a\"}")));
    let pending = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(matches!(first.as_mut().poll(cx), std::task::Poll::Pending))
    })
    .await;
    assert!(pending);
    drop(first);
    let second = writer.submit(lease_b, save(message_b, "{\"run\":\"b\"}"));
    let second = tokio::time::timeout(Duration::from_secs(2), second)
        .await
        .map_err(|_| sqlx::Error::Protocol("independent submission timed out".into()))??;
    assert_eq!(second, Receipt::Saved);
    assert_eq!(next_seq(pool, run_a).await?, 1);
    assert_eq!(next_seq(pool, run_b).await?, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_a)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_b)
            .fetch_one(pool)
            .await?,
        1
    );
    drop(writer);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .map_err(|_| sqlx::Error::Protocol("writer shutdown timed out".into()))?
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_until <= clock_timestamp() FROM flow.shard WHERE shard = $1",
        )
        .bind(shard)
        .fetch_one(pool)
        .await?
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn same_shard_batch_commits_before_dropped_receipt_expires_authority()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 20, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind("pressure-batch")
        .execute(pool)
        .await?;
    let run_a = start_for(pool, "pressure-batch", "a").await?;
    let run_b = start_for(pool, "pressure-batch", "b").await?;
    let lease_a = super::lease(pool, run_a, "pressure-batch-owner").await?;
    let lease_b = super::lease(pool, run_b, "pressure-batch-owner").await?;
    assert_eq!(lease_a.shard, lease_b.shard);
    let message_a = pending_id(pool, &lease_a).await?;
    let message_b = pending_id(pool, &lease_b).await?;
    let shard = lease_a.shard;
    let (writer, handle) = Writer::spawn(pool.clone(), 2);
    let counters = writer.counters();
    let mut dropped = Box::pin(writer.submit(lease_a, save(message_a, "{\"run\":\"a\"}")));
    let mut live = Box::pin(writer.submit(lease_b, save(message_b, "{\"run\":\"b\"}")));
    let dropped_pending = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(matches!(
            dropped.as_mut().poll(cx),
            std::task::Poll::Pending
        ))
    })
    .await;
    let live_pending = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(matches!(live.as_mut().poll(cx), std::task::Poll::Pending))
    })
    .await;
    assert!(dropped_pending);
    assert!(live_pending);
    drop(dropped);
    assert_eq!(live.await?, Receipt::Saved);
    assert_eq!(counters.counts(), (1, 2, 0));
    drop(writer);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .map_err(|_| sqlx::Error::Protocol("writer shutdown timed out".into()))?
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    assert_eq!(next_seq(pool, run_a).await?, 1);
    assert_eq!(next_seq(pool, run_b).await?, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = ANY($1)")
            .bind(vec![run_a, run_b])
            .fetch_one(pool)
            .await?,
        2
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_until <= clock_timestamp() FROM flow.shard WHERE shard = $1",
        )
        .bind(shard)
        .fetch_one(pool)
        .await?
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn same_shard_split_writer_preserves_committed_prefix_after_lease_revocation()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "pressure-same-shard-split";
    let first_id = start_for(pool, project, "first").await?;
    let stale_id = start_for(pool, project, "stale").await?;
    let fault_id = start_for(pool, project, "fault").await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 20, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;
    let first_lease = super::lease(pool, first_id, "pressure-split-owner").await?;
    let old_lease = super::lease(pool, first_id, "pressure-split-owner").await?;
    let stale_lease = super::lease(pool, stale_id, "pressure-split-owner").await?;
    let fault_lease = super::lease(pool, fault_id, "pressure-split-owner").await?;
    assert_eq!(first_lease.shard, stale_lease.shard);
    assert_eq!(first_lease.shard, fault_lease.shard);
    let first_message = pending_id(pool, &first_lease).await?;
    let stale_message = pending_id(pool, &stale_lease).await?;
    let fault_message = pending_id(pool, &fault_lease).await?;
    let old_lease = Lease {
        next_seq: 1,
        ..old_lease
    };
    let stale_lease = Lease {
        next_seq: stale_lease.next_seq + 1,
        ..stale_lease
    };
    let trigger = format!(
        "CREATE FUNCTION flow.test_pressure_split_fault() RETURNS trigger LANGUAGE plpgsql AS $fn$ BEGIN IF EXISTS (SELECT 1 FROM new_rows WHERE run_id = '{fault_id}') THEN RAISE EXCEPTION 'forced transient fault' USING ERRCODE = '40001'; END IF; RETURN NULL; END $fn$"
    );
    sqlx::query(&trigger).execute(pool).await?;
    sqlx::query("CREATE TRIGGER test_pressure_split_fault AFTER INSERT ON flow.record REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION flow.test_pressure_split_fault()")
        .execute(pool)
        .await?;
    let (writer, handle) = Writer::spawn(pool.clone(), 8);
    let (first, stale, fault) = tokio::join! {
        biased;
        writer.submit(first_lease, paid_save(first_message, "{\"first\":true}")),
        writer.submit(stale_lease, save(stale_message, "{\"stale\":true}")),
        writer.submit(fault_lease, save(fault_message, "{\"fault\":true}")),
    };
    assert!(matches!(first, Ok(Receipt::Stale)));
    assert!(matches!(stale, Ok(Receipt::Stale)));
    let fault_error = fault.expect_err("fault submission unexpectedly succeeded");
    assert!(fault_error.to_string().contains("forced transient fault"));
    assert_eq!(
        writer.submit(old_lease, Save::default()).await?,
        Receipt::Stale
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(first_id)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(first_id)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(stale_id)
            .fetch_one(pool)
            .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(fault_id)
            .fetch_one(pool)
            .await?,
        0
    );
    drop(writer);
    handle
        .await
        .map_err(|error| sqlx::Error::Protocol(format!("writer join failed: {error}")))?;
    sqlx::query("DROP TRIGGER test_pressure_split_fault ON flow.record")
        .execute(pool)
        .await?;
    sqlx::query("DROP FUNCTION flow.test_pressure_split_fault()")
        .execute(pool)
        .await?;
    Ok(())
}
