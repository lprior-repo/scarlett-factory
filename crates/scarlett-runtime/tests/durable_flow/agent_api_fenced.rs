use scarlett_runtime::flow::{
    owner::{self, Resumed},
    store::{
        group, inbox, projects,
        rejections::{Reason, Rejection},
        types::{Record, Save},
    },
};
use serde_json::json;

use super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver, status};

const ASK: &str = "nodes: {gate: {step: ask, config: {question: 'approve?'}}}\n";

async fn rejection_rows(pool: &sqlx::PgPool, run: uuid::Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.rejection WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn unapplied(pool: &sqlx::PgPool, run: uuid::Uuid, key: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT applied_at IS NULL FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
        .bind(run)
        .bind(key)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn group_commit_records_a_rejection_only_with_the_fenced_acknowledgement() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, PROJECT, "k", "{}", 1, "{\"input\":1}", None).await?;
    let lease = super::lease(pool, run, "fenced").await?;
    let message = inbox::pending(pool, &lease).await?.first().map(|m| m.id).ok_or("no start message")?;
    sqlx::query("INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) VALUES ($1, $2, 'external:approve', $3)")
        .bind(run)
        .bind(lease.shard)
        .bind(super::pack("{}"))
        .execute(pool)
        .await?;
    let bad: i64 = sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'external:approve'")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let save = Save {
        applied: vec![message, bad],
        rejected: vec![Rejection { key: "external:approve".into(), reason: Reason::UnknownKey }],
        records: vec![Record { origin: "host".into(), body: "{\"group\":true}".into() }],
        ..Save::default()
    };
    let mut stale = lease;
    stale.lease_no += 1;
    let result = group::commit(pool, &[(&stale, &save)]).await?;
    assert!(result.stale.contains(&run));
    assert_eq!(rejection_rows(pool, run).await?, 0);
    assert!(unapplied(pool, run, "external:approve").await?);

    let mut live = stale;
    live.lease_no -= 1;
    let result = group::commit(pool, &[(&live, &save)]).await?;
    assert!(result.saved.contains(&run), "{result:?}");
    assert_eq!(rejection_rows(pool, run).await?, 1);
    assert!(!unapplied(pool, run, "external:approve").await?);
    Ok(())
}

#[tokio::test]
async fn public_send_of_an_unprefixed_key_is_a_rejection_not_a_halt() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    assert!(projects::send(pool, PROJECT, run, "approve", "{}").await?);
    assert!(inbox::send(pool, run, "approve:again", "{}").await?);
    drive(&mut o, pool, run).await?;
    assert_eq!(status(pool, run).await?, "running");
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(
        report["rejections"],
        json!([
            {"key": "approve", "reason": "unknown_key"},
            {"key": "approve:again", "reason": "unknown_key"}
        ])
    );
    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;
    assert_eq!(owner::resume(pool, PROJECT, key, json!("go")).await?, Resumed::Accepted);
    drive(&mut o, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    Ok(())
}

#[tokio::test]
async fn corrupt_keys_the_owner_wrote_still_halt_the_run() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    sqlx::query(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body)
         SELECT run_id, shard, 'step:0:77:1', $2 FROM flow.run WHERE run_id = $1",
    )
    .bind(run)
    .bind(super::pack("{\"garbage\":true}"))
    .execute(pool)
    .await?;
    drive(&mut o, pool, run).await?;
    assert_eq!(status(pool, run).await?, "halted");
    assert_eq!(rejection_rows(pool, run).await?, 0);
    Ok(())
}

#[tokio::test]
async fn rejections_are_bounded_and_the_overflow_is_counted() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    for n in 0..105 {
        assert!(projects::send_external(pool, PROJECT, run, &format!("k{n:03}"), "{}").await?);
    }
    drive(&mut o, pool, run).await?;
    drive(&mut o, pool, run).await?;
    assert_eq!(status(pool, run).await?, "running");
    assert_eq!(rejection_rows(pool, run).await?, 100);
    let report = owner::inspect(pool, PROJECT, run).await?;
    let listed = report["rejections"].as_array().ok_or("rejections is not a list")?;
    assert_eq!(listed.len(), 100);
    assert_eq!(listed[0], json!({"key": "external:k000", "reason": "unknown_key"}));
    assert_eq!(listed[99], json!({"key": "external:k099", "reason": "unknown_key"}));
    assert_eq!(report["rejections_dropped"], 5);
    let unread: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(unread, 0);
    Ok(())
}

#[tokio::test]
async fn rejected_keys_are_redacted_in_inspect() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    assert!(projects::send_external(pool, PROJECT, run, "password=hunter2", "{}").await?);
    drive(&mut o, pool, run).await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["rejections"], json!([{"key": "[redacted]", "reason": "unknown_key"}]));
    assert!(!report.to_string().contains("hunter2"));
    Ok(())
}

