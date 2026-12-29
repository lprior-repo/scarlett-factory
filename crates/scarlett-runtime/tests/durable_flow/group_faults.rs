use scarlett_runtime::flow::store::{
    group, runs, shard,
    types::{Lease, QueuedStep, Record, Repeat, Save},
    writer::{Receipt, Writer},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn support(pool: &PgPool, project: &str) -> Result<(), sqlx::Error> {
    let shard = scarlett_runtime::flow::store::shard::for_project(project);
    sqlx::query("UPDATE flow.shard SET versions = ARRAY[1]::integer[] WHERE shard = $1")
        .bind(shard)
        .execute(pool)
        .await?;
    Ok(())
}
async fn run(pool: &PgPool, project: &str, key: &str) -> Result<(Uuid, Lease), sqlx::Error> {
    support(pool, project).await?;
    let id = runs::start(pool, project, key, "{}", 1, "{}", None).await?;
    Ok((id, super::lease(pool, id, "group-owner").await?))
}
fn save(body: &str) -> Save {
    Save {
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        ..Save::default()
    }
}

#[tokio::test]
#[ignore]
async fn commit_isolates_one_poisoned_run_in_a_valid_group() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (good, gl) = run(&db.pool, "group-good", "good").await?;
    let (bad, bl) = run(&db.pool, "group-bad", "bad").await?;
    let result = group::commit(
        &db.pool,
        &[
            (&gl, &save("{\"ok\":true}")),
            (
                &bl,
                &Save {
                    records: vec![Record {
                        origin: "poison".into(),
                        body: "{}".into(),
                    }],
                    ..Save::default()
                },
            ),
        ],
    )
    .await?;
    assert_eq!(result.saved, vec![good]);
    assert_eq!(result.halted, vec![bad]);
    assert_eq!(result.commits, 2);
    assert!(result.stale.is_empty());
    assert!(result.refresh.is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(good)
            .fetch_one(&db.pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(bad)
            .fetch_one(&db.pool)
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn malformed_json_halts_only_offending_middle_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (left, ll) = run(&db.pool, "group-left", "left").await?;
    let (mid, ml) = run(&db.pool, "group-middle", "middle").await?;
    let (right, rl) = run(&db.pool, "group-right", "right").await?;
    let r = group::commit(
        &db.pool,
        &[
            (&ll, &save("{\"left\":true}")),
            (&ml, &save("{\"broken\":")),
            (&rl, &save("{\"right\":true}")),
        ],
    )
    .await?;
    assert_eq!(r.saved, vec![left, right]);
    assert_eq!(r.halted, vec![mid]);
    for (id, status, n) in [
        (left, "running", 1_i64),
        (mid, "halted", 0),
        (right, "running", 1),
    ] {
        let row=sqlx::query("SELECT status,(SELECT count(*) FROM flow.record WHERE run_id=r.run_id) AS records FROM flow.run r WHERE run_id=$1").bind(id).fetch_one(&db.pool).await?;
        assert_eq!(row.try_get::<String, _>("status")?, status);
        assert_eq!(row.try_get::<i64, _>("records")?, n);
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn expired_group_is_stale_and_never_halted() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (id, l) = run(&db.pool, "group-expired", "expired").await?;
    super::expire(&db.pool, l.shard).await?;
    let r = group::commit(&db.pool, &[(&l, &save("{}"))]).await?;
    assert!(r.saved.is_empty());
    assert!(r.halted.is_empty());
    assert_eq!(r.stale, vec![id]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn failed_budget_group_refreshes_and_never_halts() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (id, l) = run(&db.pool, "group-budget", "budget").await?;
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling,reserved) VALUES ('group-budget',0,0)")
        .execute(&db.pool)
        .await?;
    let r = group::commit(
        &db.pool,
        &[(
            &l,
            &Save {
                reserve: 1,
                ..save("{}")
            },
        )],
    )
    .await?;
    assert!(r.saved.is_empty());
    assert!(r.halted.is_empty());
    assert_eq!(r.refresh, vec![id]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(id)
            .fetch_one(&db.pool)
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn stale_invalid_run_does_not_block_fresh_peer_on_same_shard() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (stale, sl) = run(&db.pool, "same-shard", "stale").await?;
    let (fresh, fl) = run(&db.pool, "same-shard", "fresh").await?;
    assert_eq!(sl.shard, fl.shard);
    super::expire(&db.pool, sl.shard).await?;
    let shard_lease = shard::claim(&db.pool, sl.shard, "group-owner-new", &[1], 30_000)
        .await?
        .expect("expired shard can be claimed");
    let fl = runs::view(&db.pool, &shard_lease, fresh)
        .await?
        .expect("fresh run remains live");
    let r = group::commit(
        &db.pool,
        &[(&sl, &save("")), (&fl, &save("{\"fresh\":true}"))],
    )
    .await?;
    assert_eq!(r.stale, vec![stale]);
    assert_eq!(r.saved, vec![fresh]);
    let fl = runs::view(&db.pool, &shard_lease, fresh)
        .await?
        .expect("fresh run remains live after commit");
    assert_eq!(
        group::commit(&db.pool, &[(&fl, &save("{\"again\":true}"))])
            .await?
            .saved,
        vec![fresh]
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn duplicate_inbox_mark_halts_only_malformed_current_turn() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (bad, bl) = run(&db.pool, "inbox-isolation", "bad").await?;
    let (good, gl) = run(&db.pool, "inbox-isolation", "good").await?;
    let id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id=$1 ORDER BY inbox_id LIMIT 1",
    )
    .bind(bad)
    .fetch_one(&db.pool)
    .await?;
    let s = Save {
        applied: vec![id, id],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"broken\":".into(),
        }],
        ..Save::default()
    };
    let r = group::commit(&db.pool, &[(&bl, &s), (&gl, &save("{\"healthy\":true}"))]).await?;
    assert_eq!(r.halted, vec![bad]);
    assert_eq!(r.saved, vec![good]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn out_of_order_inbox_marks_do_not_poison_healthy_peer() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (bad, bl) = run(&db.pool, "inbox-order", "bad").await?;
    let (good, gl) = run(&db.pool, "inbox-order", "good").await?;
    let ids: Vec<i64> =
        sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id=$1 ORDER BY inbox_id")
            .bind(bad)
            .fetch_all(&db.pool)
            .await?;
    let s = Save {
        applied: ids.into_iter().rev().collect(),
        records: vec![Record {
            origin: "host".into(),
            body: "{\"broken\":".into(),
        }],
        ..Save::default()
    };
    let r = group::commit(&db.pool, &[(&bl, &s), (&gl, &save("{\"healthy\":true}"))]).await?;
    assert_eq!(r.halted, vec![bad]);
    assert_eq!(r.saved, vec![good]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn writer_returns_real_receipts_tracks_counters_and_rolls_back_commands()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (good, gl) = run(&db.pool, "writer-good", "good").await?;
    let (bad, bl) = run(&db.pool, "writer-bad", "bad").await?;
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling,reserved) VALUES ('writer-bad',0,0)")
        .execute(&db.pool)
        .await?;
    let (w, h) = Writer::spawn(db.pool.clone(), 8);
    let a = w.submit(gl, save("{\"ok\":true}")).await?;
    let b = w
        .submit(
            bl,
            Save {
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"staged\":true}".into(),
                }],
                steps: vec![QueuedStep {
                    firing: 42,
                    attempt: 0,
                    queue: "cpu".into(),
                    body: "{}".into(),
                    machine: "".into(),
                    repeat: Repeat::Safe,
                }],
                reserve: 1,
                ..Save::default()
            },
        )
        .await?;
    assert!(matches!(a, Receipt::Saved));
    assert!(matches!(b, Receipt::Refresh));
    assert_eq!(w.counters().counts(), (1, 1, 1));
    drop(w);
    h.await
        .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(good)
            .fetch_one(&db.pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(bad)
            .fetch_one(&db.pool)
            .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id=$1")
            .bind(bad)
            .fetch_one(&db.pool)
            .await?,
        0
    );
    Ok(())
}
