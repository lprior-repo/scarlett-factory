use scarlett_runtime::flow::store::{
    codec, group, inbox, runs, shard, takeover,
    types::{Lease, QueuedStep, Record, Repeat, Save},
    writer::{Receipt, Writer},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, project: &str, key: &str) -> Result<(Uuid, Lease), sqlx::Error> {
    let id = crate::seed_run(pool, project, key, "{}", 1, "{}", None).await?;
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
async fn duplicate_retry_timers_halt_only_poisoned_run_without_partial_effects()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (bad, bad_lease) = run(&db.pool, "duplicate-timer-group", "bad").await?;
    let (good, good_lease) = run(&db.pool, "duplicate-timer-group", "good").await?;
    let timer = || scarlett_runtime::flow::store::types::Timer {
        firing: 17,
        attempt: 0,
        kind: "retry".into(),
        delay_ms: 1_000,
    };
    let poisoned = Save {
        records: vec![Record {
            origin: "host".into(),
            body: "{\"bad\":true}".into(),
        }],
        timers: vec![timer(), timer()],
        ..Save::default()
    };
    let healthy = Save {
        records: vec![Record {
            origin: "host".into(),
            body: "{\"good\":true}".into(),
        }],
        timers: vec![timer()],
        ..Save::default()
    };
    let result = group::commit(
        &db.pool,
        &[(&bad_lease, &poisoned), (&good_lease, &healthy)],
    )
    .await?;
    assert_eq!(result.halted, vec![bad]);
    assert_eq!(result.saved, vec![good]);
    assert_eq!(result.commits, 2);
    for (run_id, records, timers) in [(bad, 0_i64, 0_i64), (good, 1, 1)] {
        let row = sqlx::query("SELECT (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records, (SELECT count(*) FROM flow.timer WHERE run_id = $1) AS timers").bind(run_id).fetch_one(&db.pool).await?;
        assert_eq!(row.try_get::<i64, _>("records")?, records);
        assert_eq!(row.try_get::<i64, _>("timers")?, timers);
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_until > clock_timestamp() FROM flow.shard WHERE shard = $1"
        )
        .bind(good_lease.shard)
        .fetch_one(&db.pool)
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn duplicate_dispatched_steps_halt_only_poisoned_run_without_partial_effects()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (bad, bad_lease) = run(&db.pool, "duplicate-step-group", "bad").await?;
    let (good, good_lease) = run(&db.pool, "duplicate-step-group", "good").await?;
    let step = || QueuedStep {
        firing: 23,
        attempt: 0,
        queue: "cpu".into(),
        body: "{}".into(),
        machine: "machine-a".into(),
        repeat: Repeat::Safe,
    };
    let poisoned = Save {
        records: vec![Record {
            origin: "host".into(),
            body: "{\"bad\":true}".into(),
        }],
        steps: vec![step(), step()],
        ..Save::default()
    };
    let healthy = Save {
        records: vec![Record {
            origin: "host".into(),
            body: "{\"good\":true}".into(),
        }],
        steps: vec![step()],
        ..Save::default()
    };
    let result = group::commit(
        &db.pool,
        &[(&bad_lease, &poisoned), (&good_lease, &healthy)],
    )
    .await?;
    assert_eq!(result.halted, vec![bad]);
    assert_eq!(result.saved, vec![good]);
    assert_eq!(result.commits, 2);
    for (run_id, records, steps) in [(bad, 0_i64, 0_i64), (good, 1, 1)] {
        let row = sqlx::query("SELECT (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records, (SELECT count(*) FROM flow.step WHERE run_id = $1) AS steps").bind(run_id).fetch_one(&db.pool).await?;
        assert_eq!(row.try_get::<i64, _>("records")?, records);
        assert_eq!(row.try_get::<i64, _>("steps")?, steps);
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_until > clock_timestamp() FROM flow.shard WHERE shard = $1"
        )
        .bind(good_lease.shard)
        .fetch_one(&db.pool)
        .await?
    );
    Ok(())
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
async fn external_child_dedupe_collision_halts_only_child() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project = "external-child-parent";
    let parent = crate::seed_run(&db.pool, project, "parent", "{}", 1, "{}", None).await?;
    let child = crate::seed_run(&db.pool, project, "child", "{}", 1, "{}", Some(parent)).await?;
    let (sibling, sibling_lease) = run(&db.pool, "external-child-sibling", "sibling").await?;
    let child_lease = super::lease(&db.pool, child, "external-child").await?;
    let child_start = inbox::pending(&db.pool, &child_lease)
        .await?
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing child start inbox".into()))?
        .id;
    let key = format!("child:{child}");
    let reserved = codec::pack("{\"reserved\":true}")?;
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, $2, $3 FROM flow.run WHERE run_id = $1",
    )
    .bind(parent)
    .bind(&key)
    .bind(&reserved)
    .execute(&db.pool)
    .await?;
    assert!(
        inbox::send(&db.pool, parent, &key, "{\"forged\":true}")
            .await
            .is_err()
    );
    let before = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT body FROM flow.inbox WHERE run_id=$1 AND dedupe_key=$2",
    )
    .bind(parent)
    .bind(&key)
    .fetch_one(&db.pool)
    .await?;
    let terminal = Save {
        applied: vec![child_start],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"child\":true}".into(),
        }],
        finish: Some(("success".into(), "{}".into())),
        ..Save::default()
    };
    let result = group::commit(
        &db.pool,
        &[
            (&child_lease, &terminal),
            (&sibling_lease, &save("{\"healthy\":true}")),
        ],
    )
    .await?;
    assert_eq!(result.halted, vec![child]);
    assert_eq!(result.saved, vec![sibling]);
    assert_eq!(result.commits, 2);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id=$1")
            .bind(child)
            .fetch_one(&db.pool)
            .await?,
        "halted"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(sibling)
            .fetch_one(&db.pool)
            .await?,
        1
    );
    let after = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT body FROM flow.inbox WHERE run_id=$1 AND dedupe_key=$2",
    )
    .bind(parent)
    .bind(&key)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(after, before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND dedupe_key=$2"
        )
        .bind(parent)
        .bind(&key)
        .fetch_one(&db.pool)
        .await?,
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn only_current_poisoned_child_cleans_up_and_wakes_parent_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "halted-child";
    let parent = crate::seed_run(pool, project, "parent", "{}", 1, "{}", None).await?;
    let child = crate::seed_run(pool, project, "child", "{}", 1, "{}", Some(parent)).await?;
    let old = super::lease(pool, child, "group-owner").await?;
    let dispatch = local_save();
    assert_eq!(
        group::commit(pool, &[(&old, &dispatch)]).await?.saved,
        vec![child]
    );
    let poison = Save {
        finish: Some(("success".into(), "{}".into())),
        restart: Some("{}".into()),
        reserve: 1,
        ..save("{}")
    };
    assert_eq!(
        group::commit(pool, &[(&old, &poison)]).await?.stale,
        vec![child]
    );
    let key = format!("child:{child}");
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state = 'running' AND local_lease = $1
               AND NOT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id = $2 AND dedupe_key = $3)
             FROM flow.step WHERE run_id = $4",
        )
        .bind(old.lease_no)
        .bind(parent)
        .bind(&key)
        .bind(child)
        .fetch_one(pool)
        .await?
    );
    let current = super::lease(pool, child, "group-owner").await?;
    assert_eq!(
        group::commit(pool, &[(&current, &poison)]).await?.halted,
        vec![child]
    );
    assert_eq!(
        group::commit(pool, &[(&current, &poison)]).await?.stale,
        vec![child]
    );
    let notifications: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2 AND applied_at IS NULL",
    )
    .bind(parent)
    .bind(key)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        notifications,
        vec![codec::pack(&format!(
            "{{\"event\":\"child.finished\",\"run_id\":\"{child}\",\"status\":\"halted\"}}"
        ))?]
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.status = 'halted' AND r.finished_at IS NOT NULL AND r.execution = 0
               AND r.next_seq = 1 AND s.state = 'dropped' AND s.local_lease IS NULL
               AND (SELECT count(*) FROM flow.record WHERE run_id = $1) = 1
               AND (SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL) = 1
             FROM flow.run r JOIN flow.step s USING (run_id) WHERE r.run_id = $1",
        )
        .bind(child)
        .fetch_one(pool)
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn losing_authority_during_halt_rolls_back_status_and_parent_wake() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "halt-expiry";
    let parent = crate::seed_run(pool, project, "parent", "{}", 1, "{}", None).await?;
    let child = crate::seed_run(pool, project, "child", "{}", 1, "{}", Some(parent)).await?;
    let lease = super::lease(pool, child, "group-owner").await?;
    sqlx::raw_sql(
        "CREATE FUNCTION flow.expire_during_halt() RETURNS trigger LANGUAGE plpgsql AS $fn$
         BEGIN
             UPDATE flow.shard SET lease_until = clock_timestamp() WHERE shard = NEW.shard;
             RETURN NULL;
         END $fn$;
         CREATE TRIGGER expire_during_halt AFTER UPDATE ON flow.run
         FOR EACH ROW WHEN (NEW.status = 'halted') EXECUTE FUNCTION flow.expire_during_halt();",
    )
    .execute(pool)
    .await?;
    let result = group::commit(pool, &[(&lease, &save("invalid"))]).await?;
    assert_eq!(result.stale, vec![child]);
    assert_eq!(result.commits, 0);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status = 'running' AND result IS NULL AND finished_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id = $2 AND dedupe_key LIKE 'child:%')
             FROM flow.run WHERE run_id = $1",
        )
        .bind(child)
        .bind(parent)
        .fetch_one(pool)
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn competing_budget_saves_commit_once_and_refresh_the_loser() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project = "split-budget";
    let (first, a) = run(&db.pool, project, "first").await?;
    let (second, b) = run(&db.pool, project, "second").await?;
    sqlx::query("INSERT INTO flow.budget(project_id, ceiling) VALUES ($1, 1) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(&db.pool)
        .await?;
    let paid = Save {
        reserve: 1,
        ..local_save()
    };
    let result = group::commit(&db.pool, &[(&a, &paid), (&b, &paid)]).await?;
    assert_eq!(result.saved, vec![first]);
    assert_eq!(result.refresh, vec![second]);
    assert_eq!(result.commits, 1);
    assert!(result.halted.is_empty());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT b.reserved = 1 AND r.status = 'waiting-budget' AND r.next_seq = 0
               AND s.lease_until > clock_timestamp()
               AND NOT EXISTS (SELECT 1 FROM flow.step WHERE run_id = r.run_id)
             FROM flow.run r JOIN flow.budget b USING (project_id)
             JOIN flow.shard s USING (shard) WHERE r.run_id = $1",
        )
        .bind(second)
        .fetch_one(&db.pool)
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn failed_budget_group_refreshes_and_never_halts() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (id, l) = run(&db.pool, "group-budget", "budget").await?;
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling,reserved) VALUES ('group-budget',0,0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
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
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling,reserved) VALUES ('writer-bad',0,0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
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

fn local_save() -> Save {
    Save {
        steps: vec![QueuedStep {
            firing: 11,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "local".into(),
            repeat: Repeat::Safe,
        }],
        local: vec![(11, 0)],
        ..save("{}")
    }
}

fn other_project(excluded: &[i16]) -> String {
    (0..100)
        .map(|n| format!("group-split-{n}"))
        .find(|name| !excluded.contains(&shard::for_project(name)))
        .expect("distinct project shard")
}

async fn split_fault(use_writer: bool) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let first_project = "first-split";
    let (first, a) = run(pool, first_project, "first").await?;
    let first_shard = a.shard;
    let first_slot = shard::for_project(first_project);
    let project = other_project(&[first_slot]);
    let (_, mut b) = run(pool, &project, "stale").await?;
    b.next_seq += 1;
    let (fault, c) = run(pool, &project, "fault").await?;
    let last_project = other_project(&[first_slot, shard::for_project(&project)]);
    let (last, d) = run(pool, &last_project, "last").await?;
    super::expire(pool, d.shard).await?;
    let replacement = shard::claim(pool, d.shard, &d.owner, &[1], 30_000)
        .await?
        .expect("replacement owner");
    let code = if use_writer { "08007" } else { "40001" };
    sqlx::raw_sql(&format!(
        "CREATE FUNCTION flow.fail_commit() RETURNS trigger LANGUAGE plpgsql AS $fn$
         BEGIN
             RAISE EXCEPTION 'split commit fault' USING ERRCODE = '{code}';
         END $fn$;
         CREATE CONSTRAINT TRIGGER fail_commit AFTER INSERT ON flow.record
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.run_id = '{fault}')
         EXECUTE FUNCTION flow.fail_commit();"
    ))
    .execute(pool)
    .await?;
    if use_writer {
        let (writer, handle) = Writer::spawn(pool.clone(), 8);
        let (saved, stale, failed, unsent) = tokio::join! {
            biased;
            writer.submit(a, local_save()),
            writer.submit(b, save("{}")),
            writer.submit(c, save("{}")),
            writer.submit(d, save("{}")),
        };
        assert_eq!(saved?, Receipt::Stale);
        assert_eq!(stale?, Receipt::Stale);
        assert!(
            failed
                .unwrap_err()
                .to_string()
                .contains("split commit fault")
        );
        assert!(unsent.is_err());
        assert_eq!(writer.counters().counts(), (1, 1, 2));
        drop(writer);
        handle.await.expect("writer shutdown");
    } else {
        let error = group::commit(
            pool,
            &[
                (&a, &local_save()),
                (&b, &save("{}")),
                (&c, &save("{}")),
                (&d, &save("{}")),
            ],
        )
        .await
        .expect_err("the caller has no per-run receipts");
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some(code)
        );
    }
    assert!(runs::view(pool, &replacement, last).await?.is_some());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status = 'running' AND next_seq = 0 AND lease_until <= clock_timestamp()
               AND NOT EXISTS (SELECT 1 FROM flow.record WHERE run_id = $1)
             FROM flow.run JOIN flow.shard USING (shard) WHERE run_id = $1",
        )
        .bind(fault)
        .fetch_one(pool)
        .await?
    );
    let takeover_lease = shard::claim(pool, first_shard, "replacement", &[1], 30_000)
        .await?
        .expect("unacknowledged local work must be recoverable immediately");
    assert_eq!(takeover::recover(pool, &takeover_lease, 10).await?, 0);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.status = 'running' AND r.next_seq = 1 AND s.state = 'queued'
               AND s.local_lease IS NULL AND s.claim_no = 0
               AND (SELECT count(*) FROM flow.record WHERE run_id = $1) = 1
             FROM flow.run r JOIN flow.step s USING (run_id) WHERE r.run_id = $1",
        )
        .bind(first)
        .fetch_one(pool)
        .await?
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn unknown_writer_commit_revokes_saved_prefix_but_not_new_owner() -> Result<(), sqlx::Error> {
    split_fault(true).await
}

#[tokio::test]
#[ignore]
async fn failed_direct_group_revokes_saved_prefix_without_receipts() -> Result<(), sqlx::Error> {
    split_fault(false).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn writer_preserves_first_split_commit_and_reports_transient_fault() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let (first_id, first_lease) = run(&db.pool, "writer-split-first", "first").await?;
    let (stale_id, stale_lease) = run(&db.pool, "writer-split-stale", "stale").await?;
    let (fault_id, fault_lease) = run(&db.pool, "writer-split-fault", "fault").await?;
    let trigger = format!(
        "CREATE FUNCTION flow.test_writer_fault() RETURNS trigger LANGUAGE plpgsql AS $fn$ BEGIN IF EXISTS (SELECT 1 FROM new_rows WHERE run_id = '{fault_id}') THEN RAISE EXCEPTION 'forced transient fault' USING ERRCODE = '40001'; END IF; RETURN NULL; END $fn$"
    );
    sqlx::query(&trigger).execute(&db.pool).await?;
    sqlx::query("CREATE TRIGGER test_writer_fault AFTER INSERT ON flow.record REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION flow.test_writer_fault()").execute(&db.pool).await?;
    let stale_lease = Lease {
        next_seq: stale_lease.next_seq + 1,
        ..stale_lease
    };
    let (writer, handle) = Writer::spawn(db.pool.clone(), 8);
    let (first, stale, fault) = tokio::join!(
        writer.submit(first_lease, save("{\"first\":true}")),
        writer.submit(stale_lease, save("{\"stale\":true}")),
        writer.submit(fault_lease, save("{\"fault\":true}"))
    );
    assert!(matches!(first, Ok(Receipt::Saved)));
    assert!(matches!(stale, Ok(Receipt::Stale)));
    assert!(fault.is_err());
    drop(writer);
    let _ = handle.await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(first_id)
            .fetch_one(&db.pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(stale_id)
            .fetch_one(&db.pool)
            .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.record WHERE run_id=$1")
            .bind(fault_id)
            .fetch_one(&db.pool)
            .await?,
        0
    );
    sqlx::query("DROP TRIGGER test_writer_fault ON flow.record")
        .execute(&db.pool)
        .await?;
    sqlx::query("DROP FUNCTION flow.test_writer_fault()")
        .execute(&db.pool)
        .await?;
    Ok(())
}
