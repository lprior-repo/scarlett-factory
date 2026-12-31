use std::time::Duration;

use scarlett_runtime::flow::store::{
    codec, inbox, reconcile, runs, shard, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, ShardLease, StepKey},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

async fn start(
    pool: &PgPool,
    key: &str,
    version: i32,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    runs::start_compiled(
        pool,
        "child-wake",
        key,
        "{}",
        &super::pack("{}"),
        version,
        "{}",
        parent,
    )
    .await
}

async fn start_turn(pool: &PgPool, lease: &Lease) -> Result<Save, sqlx::Error> {
    let mut pending = inbox::pending(pool, lease).await?;
    assert_eq!(pending.len(), 1);
    let start = pending.remove(0);
    Ok(Save {
        applied: vec![start.id],
        records: vec![Record {
            origin: "host".into(),
            body: start.body,
        }],
        ..Save::default()
    })
}

async fn pending_child(pool: &PgPool) -> Result<(ShardLease, Uuid, Lease), sqlx::Error> {
    let parent = start(pool, "parent", 1, None).await?;
    let owner = super::lease(pool, parent, "parent-owner").await?;
    let save = start_turn(pool, &owner).await?;
    assert!(turn::save(pool, &owner, &save).await?);
    let child = start(pool, "child", 2, Some(parent)).await?;
    let child = super::lease(pool, child, "child-owner").await?;
    assert_eq!((owner.version, child.version), (1, 2));
    let slot = shard::for_project("child-wake") as usize;
    assert_eq!(owner.shard, shard::provision(pool, 1).await?[slot]);
    assert_eq!(child.shard, shard::provision(pool, 2).await?[slot]);
    assert_ne!(owner.shard, child.shard);
    let shard = ShardLease {
        shard: owner.shard,
        lease_no: owner.lease_no,
        owner: owner.owner,
    };
    Ok((shard, parent, child))
}

fn decode(text: &str) -> Result<Value, sqlx::Error> {
    serde_json::from_str(text).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

async fn wake(
    pool: &PgPool,
    shard: &ShardLease,
    parent: Uuid,
    child: Uuid,
    status: &str,
) -> Result<i64, sqlx::Error> {
    let pending = inbox::gather_keyed(pool, shard, 2).await?;
    assert_eq!(pending.len(), 1);
    let (run, key, message) = &pending[0];
    assert_eq!(*run, parent);
    assert_eq!(key, &format!("child:{child}"));
    assert_eq!(
        decode(&message.body)?,
        json!({"event": "child.finished", "run_id": child, "status": status})
    );
    Ok(message.id)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn missing_child_step_halts_and_wakes_parent_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (shard, parent, child) = pending_child(pool).await?;
    let key = StepKey {
        run_id: child.run_id,
        execution: child.execution,
        firing: 7,
        attempt: 2,
    };
    let mut save = start_turn(pool, &child).await?;
    save.steps.push(QueuedStep {
        firing: key.firing,
        attempt: key.attempt,
        queue: "cpu".into(),
        body: "{}".into(),
        machine: String::new(),
        repeat: Repeat::Safe,
    });
    assert!(turn::save(pool, &child, &save).await?);
    let child = super::lease(pool, child.run_id, &child.owner).await?;
    assert!(reconcile::owed(pool, &child, &[key]).await?);
    let state: String = sqlx::query_scalar(
        "DELETE FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
         RETURNING state",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(pool)
    .await?;
    assert_eq!(state, "queued");
    assert!(inbox::gather(pool, &shard, 1).await?.is_empty());
    assert!(!reconcile::owed(pool, &child, &[key]).await?);
    let first = wake(pool, &shard, parent, child.run_id, "halted").await?;
    assert!(!reconcile::owed(pool, &child, &[key]).await?);
    assert_eq!(
        wake(pool, &shard, parent, child.run_id, "halted").await?,
        first
    );
    let (status, result): (String, Vec<u8>) =
        sqlx::query_as("SELECT status, result FROM flow.run WHERE run_id = $1")
            .bind(child.run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(status, "halted");
    assert_eq!(
        decode(&codec::unpack(&result)?)?,
        json!({
            "error": "missing_step",
            "steps": [{
                "run_id": key.run_id,
                "execution": key.execution,
                "firing": key.firing,
                "attempt": key.attempt,
            }],
        })
    );
    Ok(())
}

async fn blocked_by(pool: &PgPool, blockers: &[i32]) -> Result<i32, sqlx::Error> {
    loop {
        let waiter = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity
             WHERE datname = current_database() AND pid <> ALL($1::integer[])
               AND pg_blocking_pids(pid) && $1",
        )
        .bind(blockers)
        .fetch_optional(pool)
        .await?;
        if let Some(pid) = waiter {
            return Ok(pid);
        }
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_parent_start_allows_cross_version_child_wake() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (shard, parent, child) = pending_child(pool).await?;
    let mut save = start_turn(pool, &child).await?;
    save.finish = Some(("success".into(), "{}".into()));
    let mut gate = pool.begin().await?;
    let gate_pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM flow.run WHERE run_id = $1 FOR UPDATE")
            .bind(parent)
            .fetch_one(&mut *gate)
            .await?;
    let duplicate = async {
        let save_pid = blocked_by(pool, &[gate_pid]).await?;
        let release = async {
            blocked_by(pool, &[gate_pid, save_pid]).await?;
            let shared =
                sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR SHARE SKIP LOCKED")
                    .bind(shard.shard)
                    .fetch_optional(pool)
                    .await?;
            assert!(shared.is_none());
            sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR KEY SHARE NOWAIT")
                .bind(shard.shard)
                .fetch_one(pool)
                .await?;
            gate.rollback().await
        };
        tokio::try_join!(start(pool, "parent", 1, None), release)
    };
    let (saved, (existing, ())) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(turn::save(pool, &child, &save), duplicate)
    })
    .await
    .map_err(|_| sqlx::Error::Protocol("cross-version child wake timed out".into()))??;
    assert!(saved);
    assert_eq!(existing, parent);
    wake(pool, &shard, parent, child.run_id, "success").await?;
    Ok(())
}
