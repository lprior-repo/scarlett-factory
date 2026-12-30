use std::fmt::Write;

use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{recovery, types::StepKey},
};
use serde_json::{Value, json};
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
    .bind(&[baseline, valid, damaged][..])
    .bind((NOOPS + 1) as i64)
    .fetch_one(pool)
    .await?;
    assert_eq!(waiting, 3);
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
    drive_to_idle(&mut second).await?;
    let expected = evidence(pool, baseline).await?;
    assert_eq!(evidence(pool, valid).await?, expected);
    assert_eq!(evidence(pool, damaged).await?, expected);
    Ok(())
}
