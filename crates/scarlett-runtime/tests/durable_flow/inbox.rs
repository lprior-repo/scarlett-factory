use scarlett_runtime::flow::store::{
    inbox, projects, steps, turn,
    types::{Lease, Record, Save, ShardLease},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn setup(pool: &PgPool, key: &str) -> Result<(Uuid, Lease), sqlx::Error> {
    let run = crate::seed_run(pool, "inbox-tests", key, "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "inbox-test-owner").await?;
    Ok((run, lease))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn send_to_missing_run_is_ignored() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    assert!(!inbox::send(&db.pool, Uuid::new_v4(), "missing", "{}").await?);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_delivery_is_stored_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, _) = setup(&db.pool, "duplicate").await?;
    assert!(inbox::send(&db.pool, run, "answer-1", "{\"value\":1}").await?);
    assert!(!inbox::send(&db.pool, run, "answer-1", "{\"value\":1}").await?);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'answer-1'",
    )
    .bind(run)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn gather_preserves_post_start_out_of_order_commits_and_duplicate_contention()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = setup(&db.pool, "ordering-contention").await?;
    let shard_lease = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    let (first, second) = tokio::join!(
        inbox::send(&db.pool, run, "post-start-a", "{\"order\":\"a\"}"),
        inbox::send(&db.pool, run, "post-start-b", "{\"order\":\"b\"}"),
    );
    assert!(first?);
    assert!(second?);
    let initial = inbox::gather(&db.pool, &shard_lease, 20).await?;
    assert!(
        initial
            .iter()
            .any(|(id, message)| *id == run && message.body == "{\"order\":\"a\"}")
    );
    assert!(
        initial
            .iter()
            .any(|(id, message)| *id == run && message.body == "{\"order\":\"b\"}")
    );
    let (duplicate_a, duplicate_b) = tokio::join!(
        inbox::send(&db.pool, run, "same-key", "{\"winner\":\"a\"}"),
        inbox::send(&db.pool, run, "same-key", "{\"winner\":\"b\"}"),
    );
    assert_ne!(duplicate_a?, duplicate_b?);
    let later = inbox::gather(&db.pool, &shard_lease, 20).await?;
    let duplicate_rows = later
        .iter()
        .filter(|(id, message)| {
            *id == run
                && (message.body == "{\"winner\":\"a\"}" || message.body == "{\"winner\":\"b\"}")
        })
        .count();
    assert_eq!(duplicate_rows, 1);
    assert!(
        later
            .iter()
            .any(|(id, message)| *id == run && message.body == "{\"order\":\"a\"}")
    );
    assert!(
        later
            .iter()
            .any(|(id, message)| *id == run && message.body == "{\"order\":\"b\"}")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn public_internal_step_key_cannot_consume_worker_result() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = setup(&db.pool, "internal-key").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, 7, 0, $2, 'cpu', '', 'safe', $3)",
    )
    .bind(run)
    .bind(lease.shard)
    .bind(super::pack("{}"))
    .execute(&db.pool)
    .await?;
    let claim = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("step claim missing".into()))?;
    let rejected = inbox::send(&db.pool, run, "step:0:7:0", "{\"spoofed\":true}").await;
    assert!(matches!(rejected, Err(sqlx::Error::Protocol(_))));
    let scope_rejected = inbox::send(&db.pool, run, "scope:0:9:1", "{\"spoofed\":true}").await;
    assert!(matches!(scope_rejected, Err(sqlx::Error::Protocol(_))));
    assert!(steps::complete(&db.pool, &claim, "{\"worker\":true}").await?);
    let shard_lease = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    let gathered = inbox::gather(&db.pool, &shard_lease, 20).await?;
    let messages: Vec<_> = gathered
        .iter()
        .filter(|(id, _)| *id == run)
        .map(|(_, message)| message.body.as_str())
        .collect();
    assert_eq!(messages, vec!["{}", "{\"worker\":true}"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn reserved_start_key_is_rejected_without_replacing_start_event() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = setup(&db.pool, "reserved-start-key").await?;
    let inbox_rejected = inbox::send(&db.pool, run, "start", "{\"spoofed\":true}").await;
    assert!(matches!(inbox_rejected, Err(sqlx::Error::Protocol(_))));
    let projects_rejected =
        projects::send(&db.pool, "inbox-tests", run, "start", "{\"spoofed\":true}").await;
    assert!(matches!(projects_rejected, Err(sqlx::Error::Protocol(_))));
    assert!(inbox::send(&db.pool, run, "start-extra", "{\"ok\":true}").await?);
    let pending = inbox::pending(&db.pool, &lease).await?;
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].body, "{}");
    assert_eq!(pending[1].body, "{\"ok\":true}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn project_external_keys_cannot_impersonate_inbox_receipts() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = setup(&db.pool, "external-keys").await?;
    let owner = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    let project = "inbox-tests";
    for key in [
        "start",
        "step:0:1:0",
        "scope:0:1:1",
        "restart:1",
        "internal:test",
        "control:0:1:0",
        "machine:worker",
        "child:run",
        "external:start",
    ] {
        assert!(matches!(
            projects::send(&db.pool, project, run, key, "{}").await,
            Err(sqlx::Error::Protocol(_))
        ));
        assert!(matches!(
            inbox::send(&db.pool, run, key, "{}").await,
            Err(sqlx::Error::Protocol(_))
        ));
    }
    let body = r#"{"source": "outside"}"#;
    assert!(!projects::send_external(&db.pool, "other", run, "start", body).await?);
    assert!(projects::send_external(&db.pool, project, run, "start", body).await?);
    assert!(!projects::send_external(&db.pool, project, run, "start", "{}").await?);
    assert!(projects::send_external(&db.pool, project, run, "external:start", "{}").await?);
    let rows = inbox::gather_keyed(&db.pool, &owner, 20).await?;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|(id, _, _)| *id == run));
    assert_eq!(rows[0].1, "start");
    assert_eq!(rows[0].2.body, "{}");
    assert_eq!(rows[1].1, "external:start");
    assert_eq!(rows[1].2.body, body);
    assert_eq!(rows[2].1, "external:external:start");
    assert!(
        turn::save(
            &db.pool,
            &lease,
            &Save {
                applied: vec![rows[0].2.id, rows[1].2.id],
                records: vec![Record {
                    origin: "host".into(),
                    body: "{}".into(),
                }],
                ..Save::default()
            },
        )
        .await?
    );
    assert_eq!(inbox::gather_keyed(&db.pool, &owner, 20).await?, rows[2..]);
    super::expire(&db.pool, owner.shard).await?;
    assert!(inbox::gather_keyed(&db.pool, &owner, 20).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn halted_child_wakes_parent_despite_identical_external_key() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "inbox-tests";
    let parent = crate::seed_run(pool, project, "parent", "{}", 1, "{}", None).await?;
    let child = crate::seed_run(pool, project, "child", "{}", 1, "{}", Some(parent)).await?;
    let lease = super::lease(pool, child, "inbox-test-owner").await?;
    let key = format!("child:{child}");
    assert!(projects::send_external(pool, project, parent, &key, "{}").await?);
    let start = inbox::pending(pool, &lease).await?[0].id;
    let finish = Save {
        applied: vec![start],
        records: vec![Record {
            origin: "host".into(),
            body: "{}".into(),
        }],
        finish: Some(("halted".into(), "{}".into())),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &finish).await?);
    assert!(!turn::save(pool, &lease, &finish).await?);
    let owner = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner,
    };
    let rows = inbox::gather_keyed(pool, &owner, 20).await?;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|(id, _, _)| *id == parent));
    assert_eq!(rows[1].1, format!("external:{key}"));
    assert_eq!(rows[2].1, key);
    assert_eq!(
        rows[2].2.body,
        format!("{{\"event\":\"child.finished\",\"run_id\":\"{child}\",\"status\":\"halted\"}}")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn gather_is_shard_scoped_oldest_first_and_capped() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = setup(&db.pool, "gather-batch").await?;
    let owner = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    for index in 0..105 {
        assert!(
            inbox::send(
                &db.pool,
                run,
                &format!("message-{index:03}"),
                &format!("{{\"index\":{index}}}"),
            )
            .await?
        );
    }
    let gathered = inbox::gather(&db.pool, &owner, 100).await?;
    assert_eq!(gathered.len(), 100);
    assert!(gathered.iter().all(|(id, _)| *id == run));
    assert_eq!(gathered[0].1.body, "{}");
    assert_eq!(gathered[99].1.body, "{\"index\":98}");
    let ids: Vec<i64> = gathered.iter().map(|(_, message)| message.id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE shard = $1 AND applied_at IS NULL",
    )
    .bind(lease.shard)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(waiting, 106);

    let second = crate::seed_run(&db.pool, "inbox-tests", "later", "{}", 1, "{}", None).await?;
    assert!(inbox::send(&db.pool, second, "later-message", "{\"later\":true}").await?);
    let page = inbox::gather_keyed(&db.pool, &owner, 102).await?;
    assert_eq!(page.len(), 102);
    for ((id, _, message), (expected_id, expected_message)) in page.iter().zip(&gathered) {
        assert_eq!(id, expected_id);
        assert_eq!(message, expected_message);
    }
    assert_eq!(page[100].0, second);
    assert_eq!(page[100].1, "start");
    assert_eq!(page[101].0, second);
    assert_eq!(page[101].1, "later-message");
    assert!(page.windows(2).all(|pair| pair[0].2.id < pair[1].2.id));
    let unkeyed = inbox::gather(&db.pool, &owner, 102).await?;
    assert_eq!(
        unkeyed,
        page.into_iter()
            .map(|(id, _, message)| (id, message))
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn gather_reads_unapplied_rows_across_runs_without_high_water_mark() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let (first, first_lease) = setup(&db.pool, "gather-first").await?;
    let second = crate::seed_run(
        &db.pool,
        "inbox-tests",
        "gather-second",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let owner = ShardLease {
        shard: first_lease.shard,
        lease_no: first_lease.lease_no,
        owner: first_lease.owner.clone(),
    };
    assert!(inbox::send(&db.pool, first, "first-late", "{\"n\":1}").await?);
    assert!(inbox::send(&db.pool, second, "second-late", "{\"n\":2}").await?);
    let gathered = inbox::gather(&db.pool, &owner, 20).await?;
    assert!(
        gathered
            .iter()
            .any(|(run, message)| *run == first && message.body == "{\"n\":1}")
    );
    assert!(
        gathered
            .iter()
            .any(|(run, message)| *run == second && message.body == "{\"n\":2}")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn listen_wakes_for_new_shard_message() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, _) = setup(&db.pool, "listen").await?;
    let mut listener = inbox::listen(&db.pool).await?;
    assert!(inbox::send(&db.pool, run, "listen-message", "{\"ok\":true}").await?);
    assert!(inbox::wait(&mut listener, std::time::Duration::from_secs(1)).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_save_rejects_late_pending_message_without_losing_rows() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let (run, lease) = setup(&db.pool, "terminal-late-arrival").await?;
    let pending = inbox::pending(&db.pool, &lease).await?;
    let start = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing start message".into()))?
        .id;
    assert!(inbox::send(&db.pool, run, "late-message", "{\"late\":true}").await?);
    match turn::save(
        &db.pool,
        &lease,
        &Save {
            applied: vec![start],
            records: vec![Record {
                origin: "host".into(),
                body: "{\"event\":\"terminal\"}".into(),
            }],
            finish: Some(("success".into(), "{}".into())),
            ..Save::default()
        },
    )
    .await
    {
        Err(sqlx::Error::Protocol(message)) => {
            assert_eq!(message, "terminal save has unapplied inbox messages")
        }
        other => {
            return Err(sqlx::Error::Protocol(format!(
                "unexpected result: {other:?}"
            )));
        }
    }
    let gathered = inbox::gather(
        &db.pool,
        &ShardLease {
            shard: lease.shard,
            lease_no: lease.lease_no,
            owner: lease.owner.clone(),
        },
        10,
    )
    .await?;
    assert!(
        gathered
            .iter()
            .any(|(id, message)| *id == run && message.id == start)
    );
    assert!(
        gathered
            .iter()
            .any(|(id, message)| *id == run && message.body == "{\"late\":true}")
    );
    Ok(())
}
