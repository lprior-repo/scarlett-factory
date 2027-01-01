use std::fmt::Write;

use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{
        recovery, snapshots,
        types::{Lease, StepKey},
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "snapshot-takeover";
const NOOPS: usize = 96;
const FIRST: &str = "snapshot-writer";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn drive_to_idle(owner: &mut Owner<StandardPolicy>) -> Test {
    for _ in 0..NOOPS + 8 {
        if owner.tick().await? == 0 {
            return Ok(());
        }
    }
    Err("owner never reached the wait or terminal state".into())
}

async fn answer(pool: &PgPool, run_id: Uuid) -> Test {
    let key = StepKey {
        run_id,
        execution: 0,
        firing: (NOOPS + 1) as i64,
        attempt: 1,
    };
    assert!(owner::answer(pool, PROJECT, key, json!("confirmed")).await?);
    assert!(!owner::answer(pool, PROJECT, key, json!("duplicate")).await?);
    Ok(())
}

async fn evidence(pool: &PgPool, run: Uuid) -> Test<(Value, Value)> {
    let steps: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT firing, execution = 0 AND attempt = 1 AND state = 'done'
         FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(steps.len(), NOOPS + 1);
    for (index, row) in steps.into_iter().enumerate() {
        assert_eq!(row, (index as i64 + 1, true));
    }

    let mut report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["active"], json!([]));
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    assert_eq!(outcomes.len(), NOOPS + 1);
    assert_eq!(outcomes[NOOPS]["output"], "confirmed");
    let mut starts = 0;
    let mut finishes = 0;
    for frame in report["timeline"]
        .as_array_mut()
        .ok_or("missing timeline")?
    {
        frame.as_object_mut().ok_or("invalid frame")?.remove("at");
        for event in frame["events"].as_array().ok_or("missing events")? {
            match event["kind"].as_str() {
                Some("step_started") => {
                    starts += 1;
                    assert_eq!(event["firing"], starts);
                    assert_eq!(event["attempt"], 1);
                }
                Some("finished") => {
                    finishes += 1;
                    assert_eq!(event["firing"], finishes);
                    assert_eq!(event["attempt"], 1);
                }
                Some("deliver") => {
                    assert_eq!(finishes, NOOPS);
                    finishes += 1;
                }
                _ => {}
            }
        }
    }
    assert_eq!((starts, finishes), (NOOPS + 1, NOOPS + 1));
    Ok((report["timeline"].take(), report["outcomes"].take()))
}

async fn snapshot_checksum(
    pool: &PgPool,
    lease: &Lease,
    snapshot: &snapshots::Snapshot,
) -> Test<Vec<u8>> {
    let mut hasher = Sha256::new();
    hasher.update(b"scarlett.flow.snapshot.v2\0");
    hasher.update(lease.run_id.as_bytes());
    hasher.update(lease.execution.to_be_bytes());
    hasher.update(lease.version.to_be_bytes());
    hasher.update(u64::try_from(lease.digest.len())?.to_be_bytes());
    hasher.update(&lease.digest);
    hasher.update(snapshot.next_seq.to_be_bytes());
    hasher.update(snapshot.log_bytes.to_be_bytes());
    let frames: Vec<(i64, i32, Vec<u8>)> = sqlx::query_as(
        "SELECT first_seq, count, body FROM flow.record
         WHERE run_id = $1 AND execution = $2 AND first_seq < $3 ORDER BY first_seq",
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .bind(snapshot.next_seq)
    .fetch_all(pool)
    .await?;
    let mut next_seq = 0_i64;
    let mut log_bytes = 0_i64;
    for (first_seq, count, body) in frames {
        assert_eq!(first_seq, next_seq);
        next_seq += i64::from(count);
        log_bytes += i64::try_from(body.len())?;
        hasher.update(first_seq.to_be_bytes());
        hasher.update(count.to_be_bytes());
        hasher.update(u64::try_from(body.len())?.to_be_bytes());
        hasher.update(body);
    }
    assert_eq!(next_seq, snapshot.next_seq);
    assert_eq!(log_bytes, snapshot.log_bytes);
    hasher.update(u64::try_from(snapshot.state.len())?.to_be_bytes());
    hasher.update(&snapshot.state);
    Ok(hasher.finalize().to_vec())
}

async fn publish_unsupported_snapshot(pool: &PgPool, run: Uuid) -> Test {
    let lease = super::lease(pool, run, FIRST).await?;
    let cold = recovery::load(pool, &lease).await?;
    let mut snapshot = snapshots::load(pool, &lease)
        .await?
        .ok_or("missing snapshot")?;
    assert_eq!(cold.snapshot.as_ref(), Some(&snapshot.state));
    let state = &mut snapshot.state;
    let magic = b"SCARLETT-FLOW";
    assert!(state.starts_with(magic));
    let version = state.get_mut(magic.len()).ok_or("missing version")?;
    assert_eq!(*version, 1);
    *version = u8::MAX;
    let signed_len = state.len().checked_sub(32).ok_or("missing checksum")?;
    let digest = Sha256::digest(state.get(..signed_len).ok_or("missing body")?);
    state
        .get_mut(signed_len..)
        .ok_or("missing checksum")?
        .copy_from_slice(&digest);
    let checksum = snapshot_checksum(pool, &lease, &snapshot).await?;
    let changed = sqlx::query(
        "UPDATE flow.snapshot SET state = $1, checksum = $2
         WHERE run_id = $3 AND execution = $4 AND next_seq = $5",
    )
    .bind(&snapshot.state)
    .bind(checksum)
    .bind(run)
    .bind(lease.execution)
    .bind(snapshot.next_seq)
    .execute(pool)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    let accepted = recovery::load(pool, &lease).await?;
    assert_eq!(accepted.snapshot.as_ref(), Some(&snapshot.state));
    assert_eq!(accepted.next_seq, cold.next_seq);
    assert_eq!(accepted.tail, cold.tail);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn snapshot_tail_and_bad_checksum_takeovers_match_uninterrupted_history() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let mut source = String::from("entry: task0\nnodes:\n");
    for i in 0..NOOPS {
        writeln!(source, "  task{i}: {{step: noop, next: task{}}}", i + 1)?;
    }
    writeln!(
        source,
        "  task{NOOPS}: {{step: ask, config: {{question: 'Ready?'}}}}"
    )?;
    let baseline = owner::start_yaml(pool, PROJECT, "uninterrupted", &source, json!({})).await?;
    let valid = owner::start_yaml(pool, PROJECT, "snapshot", &source, json!({})).await?;
    let damaged = owner::start_yaml(pool, PROJECT, "corrupt", &source, json!({})).await?;
    let unsupported = owner::start_yaml(pool, PROJECT, "unsupported", &source, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(baseline)
        .fetch_one(pool)
        .await?;
    let mut first = Owner::new(
        pool.to_owned(),
        FIRST.into(),
        "a".into(),
        StandardPolicy::default(),
    );
    assert!(first.claim(shard).await?);
    drive_to_idle(&mut first).await?;
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = ANY($1) AND queue = 'wait'
         AND firing = $2 AND execution = 0 AND attempt = 1 AND state = 'queued'",
    )
    .bind(&[baseline, valid, damaged, unsupported][..])
    .bind((NOOPS + 1) as i64)
    .fetch_one(pool)
    .await?;
    assert_eq!(waiting, 4);
    answer(pool, baseline).await?;
    drive_to_idle(&mut first).await?;

    let lease = super::lease(pool, valid, FIRST).await?;
    let crossing: i64 = sqlx::query_scalar(
        "SELECT first_seq + count FROM flow.record WHERE run_id = $1 AND execution = 0
         AND first_seq < 500 AND first_seq + count >= 500",
    )
    .bind(valid)
    .fetch_one(pool)
    .await?;
    let cold = recovery::load(pool, &lease).await?;
    assert!(cold.snapshot.is_some());
    assert_eq!(cold.next_seq, crossing);
    assert!(!cold.tail.is_empty());
    assert_eq!(cold.next_seq + cold.tail.len() as i64, lease.next_seq);

    let damaged_lease = super::lease(pool, damaged, FIRST).await?;
    let changed = sqlx::query(
        "UPDATE flow.snapshot SET state = set_byte(state, 0, get_byte(state, 0) # 1)
         WHERE run_id = $1 AND execution = 0 AND next_seq = $2",
    )
    .bind(damaged)
    .bind(crossing)
    .execute(pool)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    let fallback = recovery::load(pool, &damaged_lease).await?;
    assert!(fallback.snapshot.is_none());
    assert_eq!(fallback.next_seq, 0);
    assert_eq!(fallback.tail.len() as i64, damaged_lease.next_seq);
    assert_eq!(&fallback.tail[crossing as usize..], cold.tail.as_slice());

    publish_unsupported_snapshot(pool, unsupported).await?;
    super::expire(pool, shard).await?;
    let mut second = Owner::new(
        pool.to_owned(),
        "snapshot-reader".into(),
        "b".into(),
        StandardPolicy::default(),
    );
    assert!(second.claim(shard).await?);
    answer(pool, valid).await?;
    answer(pool, damaged).await?;
    answer(pool, unsupported).await?;
    drive_to_idle(&mut second).await?;
    let expected = evidence(pool, baseline).await?;
    assert_eq!(evidence(pool, valid).await?, expected);
    assert_eq!(evidence(pool, damaged).await?, expected);
    assert_eq!(evidence(pool, unsupported).await?, expected);
    Ok(())
}
