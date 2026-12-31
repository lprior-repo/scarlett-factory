use scarlett_runtime::flow::store::{expiry, inbox, runs, shard, steps, turn, types::*};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

struct Work {
    run: Uuid,
    shard: i16,
    remote: bool,
    machine: String,
    local: Vec<bool>,
}

fn seed_value(seed: u64, index: usize) -> u64 {
    let mut value = seed
        .wrapping_mul(0x9e3779b97f4a7c15)
        .wrapping_add(index as u64);
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58476d1ce4e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

async fn write_turn(
    pool: &PgPool,
    work: &mut [Work],
    owners: &[ShardLease],
    turn_no: i64,
    recovered_shard: Option<i16>,
) -> Result<(), sqlx::Error> {
    let mut batch = Vec::new();
    for owner in owners {
        for item in work.iter_mut().filter(|item| item.shard == owner.shard) {
            let lease = runs::view(pool, owner, item.run)
                .await?
                .ok_or_else(|| sqlx::Error::Protocol("missing live run".into()))?;
            let mut save = Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: format!("{{\"turn\":{turn_no},\"run\":\"{}\"}}", item.run),
                }],
                ..Save::default()
            };
            if turn_no < 9 {
                if turn_no > 1
                    && item.local[(turn_no - 2) as usize]
                    && Some(item.shard) != recovered_shard
                {
                    save.completed.push((
                        StepKey {
                            run_id: item.run,
                            execution: 0,
                            firing: turn_no - 1,
                            attempt: 0,
                        },
                        0,
                    ));
                }
                let local = item.local[(turn_no - 1) as usize];
                save.steps.push(QueuedStep {
                    firing: turn_no,
                    attempt: 0,
                    queue: "stress".into(),
                    body: format!("{{\"run\":\"{}\",\"turn\":{turn_no}}}", item.run),
                    machine: if item.remote {
                        item.machine.clone()
                    } else {
                        String::new()
                    },
                    repeat: Repeat::Safe,
                });
                if local {
                    save.local.push((turn_no, 0));
                }
            } else {
                if item.local[7] {
                    save.completed.push((
                        StepKey {
                            run_id: item.run,
                            execution: 0,
                            firing: 8,
                            attempt: 0,
                        },
                        0,
                    ));
                }
                let pending = inbox::pending(pool, &lease).await?;
                save.applied = pending.into_iter().map(|message| message.id).collect();
                save.finish = Some(("success".into(), "{}".into()));
            }
            batch.push((lease, save));
        }
    }
    for group in batch.chunks(512) {
        let refs: Vec<(&Lease, &Save)> = group.iter().map(|(lease, save)| (lease, save)).collect();
        assert!(turn::save_batch(pool, &refs).await?);
    }
    Ok(())
}

async fn drain_remote(
    pool: Arc<PgPool>,
    work: Arc<Vec<Uuid>>,
    machine: String,
) -> Result<Vec<i64>, sqlx::Error> {
    let mut firings = Vec::new();
    loop {
        let Some(claim) = steps::claim(
            &pool,
            "stress",
            &machine,
            &format!("worker-{machine}"),
            30_000,
        )
        .await?
        else {
            break;
        };
        assert!(work.contains(&claim.key.run_id));
        assert_eq!(claim.claim_no, 1);
        let body = format!(
            "{{\"run\":\"{}\",\"turn\":{}}}",
            claim.key.run_id, claim.key.firing
        );
        assert!(steps::complete(&pool, &claim, &body).await?);
        assert!(!steps::complete(&pool, &claim, &body).await?);
        firings.push(claim.key.firing);
    }
    Ok(firings)
}

#[tokio::test]
#[ignore = "requires PostgreSQL 18; run the ATT3 shard gate explicitly"]
async fn stress_durable_flow_shards() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = Arc::new(db.pool.clone());
    let count = std::env::var("SCARLETT_STRESS_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300usize)
        .max(12);
    let shards = shard::provision(&pool, 1).await?;
    for seed in [0x51_u64, 0xA7, 0xC3] {
        let mut projects = Vec::new();
        let mut used = Vec::new();
        let mut n = 0usize;
        while projects.len() < 4 {
            let project = format!("stress-{seed:02x}-{n}");
            let id = shards[shard::for_project(&project) as usize];
            if !used.contains(&id) {
                used.push(id);
                projects.push((project, id));
            }
            n += 1;
        }
        let mut work = Vec::with_capacity(count);
        for index in 0..count {
            let value = seed_value(seed, index);
            let (project, shard_id) = &projects[index % projects.len()];
            let run = crate::seed_run(&pool, project, &format!("run-{index}"), "{}", 1, "{}", None)
                .await?;
            let remote = index == 0 || (index > 0 && value % 5 == 0);
            work.push(Work {
                run,
                shard: *shard_id,
                remote,
                machine: format!("machine-{}", value % 4),
                local: (0..8)
                    .map(|turn| !remote && ((value + turn as u64) % 5 != 0))
                    .collect(),
            });
        }
        assert!(work.iter().any(|item| item.remote) && work.iter().any(|item| !item.remote));
        let mut owners = Vec::new();
        for (_, shard_id) in &projects {
            owners.push(
                shard::claim(
                    &pool,
                    *shard_id,
                    &format!("owner-{seed:02x}-{shard_id}"),
                    &[1],
                    30_000,
                )
                .await?
                .ok_or_else(|| sqlx::Error::Protocol("shard claim failed".into()))?,
            );
        }
        for item in &work {
            assert!(inbox::send(&pool, item.run, "stress-input", "{}").await?);
        }
        let recovered_target = work
            .iter_mut()
            .find(|item| item.shard == projects[0].1 && !item.remote)
            .ok_or_else(|| sqlx::Error::Protocol("missing local recovery target".into()))?;
        recovered_target.local[2] = true;
        assert!(recovered_target.local[2]);
        let ids = Arc::new(work.iter().map(|item| item.run).collect::<Vec<_>>());
        let expected_remote_claims = work
            .iter()
            .map(|item| {
                (0..8)
                    .filter(|turn| item.remote || !item.local[*turn])
                    .count()
            })
            .sum::<usize>();
        assert!(expected_remote_claims > 0);
        let mut remote_claims = 0usize;
        let mut claims_by_firing = [0usize; 8];
        let expected_recovery = work
            .iter()
            .filter(|item| item.shard == projects[0].1 && item.local[2])
            .count();
        assert!(expected_recovery > 0);
        let mut recovered_shard = None;
        for turn_no in 1..=9 {
            if turn_no == 4 {
                let old = &owners[0];
                let retained = ShardLease {
                    shard: old.shard,
                    lease_no: old.lease_no,
                    owner: old.owner.clone(),
                };
                let stale_run = work
                    .iter()
                    .find(|item| item.shard == retained.shard)
                    .ok_or_else(|| sqlx::Error::Protocol("missing stale save target".into()))?;
                let stale_lease = runs::view(&pool, &retained, stale_run.run)
                    .await?
                    .ok_or_else(|| sqlx::Error::Protocol("missing stale run lease".into()))?;
                let before = sqlx::query(
                    "SELECT r.next_seq, (SELECT count(*) FROM flow.record WHERE run_id=r.run_id) AS records, (SELECT count(*) FROM flow.step WHERE run_id=r.run_id) AS steps FROM flow.run r WHERE r.run_id=$1",
                )
                .bind(stale_run.run)
                .fetch_one(&*pool)
                .await?;
                super::expire(&pool, retained.shard).await?;
                let stale_save = Save {
                    records: vec![Record {
                        origin: "engine".into(),
                        body: format!("{{\"turn\":4,\"run\":\"{}\"}}", stale_run.run),
                    }],
                    steps: vec![QueuedStep {
                        firing: 4,
                        attempt: 0,
                        queue: "stress".into(),
                        body: format!("{{\"run\":\"{}\",\"turn\":4}}", stale_run.run),
                        machine: String::new(),
                        repeat: Repeat::Safe,
                    }],
                    ..Save::default()
                };
                assert!(!turn::save(&pool, &stale_lease, &stale_save).await?);
                let after = sqlx::query(
                    "SELECT r.next_seq, (SELECT count(*) FROM flow.record WHERE run_id=r.run_id) AS records, (SELECT count(*) FROM flow.step WHERE run_id=r.run_id) AS steps FROM flow.run r WHERE r.run_id=$1",
                )
                .bind(stale_run.run)
                .fetch_one(&*pool)
                .await?;
                assert_eq!(
                    before.get::<i64, _>("next_seq"),
                    after.get::<i64, _>("next_seq")
                );
                assert_eq!(
                    before.get::<i64, _>("records"),
                    after.get::<i64, _>("records")
                );
                assert_eq!(before.get::<i64, _>("steps"), after.get::<i64, _>("steps"));
                let lease = runs::view(
                    &pool,
                    &retained,
                    work.iter()
                        .find(|item| item.shard == retained.shard)
                        .unwrap()
                        .run,
                )
                .await?;
                assert!(lease.is_none());
                assert_eq!(expiry::sweep(&pool, 10_000).await?, 0);
                let replacement = shard::claim(
                    &pool,
                    retained.shard,
                    &format!("replacement-{seed:02x}"),
                    &[1],
                    30_000,
                )
                .await?
                .ok_or_else(|| sqlx::Error::Protocol("replacement unavailable".into()))?;
                let queued: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM flow.step
                     WHERE shard = $1 AND firing = 3 AND state = 'queued'
                       AND local_lease IS NULL AND claim_no = 0",
                )
                .bind(replacement.shard)
                .fetch_one(&*pool)
                .await?;
                assert_eq!(
                    queued as usize,
                    work.iter()
                        .filter(|item| item.shard == replacement.shard)
                        .count()
                );
                recovered_shard = Some(replacement.shard);
                owners[0] = replacement;
                let mut workers = JoinSet::new();
                for machine in 0..4 {
                    workers.spawn(drain_remote(
                        Arc::clone(&pool),
                        Arc::clone(&ids),
                        format!("machine-{machine}"),
                    ));
                }
                while let Some(result) = workers.join_next().await {
                    for firing in
                        result.map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
                    {
                        let slot = claims_by_firing
                            .get_mut((firing - 1) as usize)
                            .ok_or_else(|| sqlx::Error::Protocol("invalid firing claim".into()))?;
                        *slot += 1;
                        remote_claims += 1;
                    }
                }
            }
            let turn_recovery = if turn_no == 4 {
                recovered_shard.take()
            } else {
                None
            };
            write_turn(&pool, &mut work, &owners, turn_no, turn_recovery).await?;
            if turn_no == 3 {
                continue;
            }
            let mut workers = JoinSet::new();
            for machine in 0..4 {
                workers.spawn(drain_remote(
                    Arc::clone(&pool),
                    Arc::clone(&ids),
                    format!("machine-{machine}"),
                ));
            }
            while let Some(result) = workers.join_next().await {
                for firing in result.map_err(|e| sqlx::Error::Protocol(e.to_string().into()))?? {
                    let slot = claims_by_firing
                        .get_mut((firing - 1) as usize)
                        .ok_or_else(|| sqlx::Error::Protocol("invalid firing claim".into()))?;
                    *slot += 1;
                    remote_claims += 1;
                }
            }
        }
        let expected_by_firing: [usize; 8] = std::array::from_fn(|index| {
            work.iter()
                .filter(|item| item.remote || !item.local[index])
                .count()
                + if index == 2 { expected_recovery } else { 0 }
        });
        assert_eq!(claims_by_firing, expected_by_firing);
        assert_eq!(remote_claims, expected_by_firing.into_iter().sum::<usize>());
        assert_eq!(remote_claims, expected_remote_claims + expected_recovery);
        for item in &work {
            let row = sqlx::query("SELECT status,next_seq FROM flow.run WHERE run_id=$1")
                .bind(item.run)
                .fetch_one(&*pool)
                .await?;
            assert_eq!(row.get::<String, _>("status"), "success");
            assert_eq!(row.get::<i64, _>("next_seq"), 9);
            let rows = sqlx::query(
                "SELECT first_seq,count,body FROM flow.record WHERE run_id=$1 ORDER BY first_seq",
            )
            .bind(item.run)
            .fetch_all(&*pool)
            .await?;
            assert_eq!(rows.len(), 9);
            for (index, row) in rows.iter().enumerate() {
                let first_seq: i64 = row.get("first_seq");
                let record_count: i32 = row.get("count");
                assert_eq!(first_seq, index as i64);
                assert_eq!(record_count, 1);
                let decoded = scarlett_runtime::flow::store::codec::decode(row.get("body"))?;
                assert_eq!(decoded.len(), 1);
                assert_eq!(decoded[0].origin, "engine");
                assert_eq!(
                    decoded[0].body,
                    format!("{{\"turn\":{},\"run\":\"{}\"}}", index + 1, item.run)
                );
            }
            let unfinished: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM flow.step WHERE run_id=$1 AND state <> 'done'",
            )
            .bind(item.run)
            .fetch_one(&*pool)
            .await?;
            assert_eq!(unfinished, 0);
            let done_steps: Vec<(i32, i64, i32)> = sqlx::query_as(
                "SELECT execution, firing, attempt FROM flow.step WHERE run_id=$1 AND firing BETWEEN 1 AND 8 AND attempt=0 AND state='done' ORDER BY firing",
            )
            .bind(item.run)
            .fetch_all(&*pool)
            .await?;
            assert_eq!(done_steps.len(), 8);
            for (firing, step) in done_steps.iter().enumerate() {
                assert_eq!(*step, (0, firing as i64 + 1, 0));
            }
            let pending: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NULL",
            )
            .bind(item.run)
            .fetch_one(&*pool)
            .await?;
            assert_eq!(pending, 0);
        }
        for owner in &owners {
            super::expire(&pool, owner.shard).await?;
        }
    }
    Ok(())
}
