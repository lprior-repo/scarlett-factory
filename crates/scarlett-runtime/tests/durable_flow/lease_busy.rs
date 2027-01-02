use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{
    projects, runs, shard, turn,
    types::{Record, Save, ShardLease},
};
use serde_json::json;
use sqlx::{PgPool, Row};

fn distinct_projects() -> Result<(String, String), sqlx::Error> {
    let mut seen: Vec<i16> = Vec::new();
    let mut first: Option<String> = None;
    for index in 0..10_000 {
        let candidate = format!("lease-busy-{index}");
        let slot = shard::for_project(&candidate);
        if !seen.contains(&slot) {
            seen.push(slot);
            if first.is_none() {
                first = Some(candidate);
            } else {
                return Ok((first.ok_or(sqlx::Error::Protocol("first project missing".into()))?, candidate));
            }
        }
    }
    Err(sqlx::Error::Protocol("distinct shard projects missing".into()))
}

async fn lease_no(pool: &PgPool, shard_id: i16) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT lease_no FROM flow.shard WHERE shard = $1")
        .bind(shard_id)
        .fetch_one(pool)
        .await
}

async fn lock_shard(pool: &PgPool, shard_id: i16) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query("SELECT 1 FROM flow.shard WHERE shard = $1 FOR NO KEY UPDATE")
        .bind(shard_id)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(row.try_get::<i32, _>(0)?, 1);
    Ok(tx)
}

#[tokio::test]
async fn busy_renewal_keeps_both_shards_and_recovers_after_lock_release()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let (first_project, second_project) = distinct_projects()?;
    let source = include_str!("../../../scarlett-flow/examples/branching.yaml");
    let first_run = owner::start_yaml(pool, &first_project, "busy", source, json!({})).await?;
    let second_run = owner::start_yaml(pool, &second_project, "busy", source, json!({})).await?;
    let first_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(first_run)
        .fetch_one(pool)
        .await?;
    let second_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(second_run)
        .fetch_one(pool)
        .await?;
    assert_ne!(first_shard, second_shard);
    let mut driver = Owner::new(
        pool.to_owned(),
        "busy-owner".into(),
        "busy-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(first_shard).await?);
    assert!(driver.claim(second_shard).await?);
    let first_no = lease_no(pool, first_shard).await?;
    let second_no = lease_no(pool, second_shard).await?;
    let guard = lock_shard(pool, first_shard).await?;
    assert_eq!(
        shard::renew_outcome(
            pool,
            &ShardLease { shard: first_shard, lease_no: first_no, owner: "busy-owner".into() },
            30_000,
        )
        .await?,
        shard::RenewOutcome::Busy
    );
    assert!(driver.renew().await?);
    assert_eq!(lease_no(pool, first_shard).await?, first_no);
    assert_eq!(lease_no(pool, second_shard).await?, second_no);
    guard.rollback().await?;
    assert_eq!(
        shard::renew_outcome(
            pool,
            &ShardLease { shard: first_shard, lease_no: first_no, owner: "busy-owner".into() },
            30_000,
        )
        .await?,
        shard::RenewOutcome::Renewed
    );
    assert!(driver.renew().await?);
    for _ in 0..32 {
        driver.tick().await?;
        if projects::status(pool, &first_project, first_run).await?.as_deref() == Some("success")
            && projects::status(pool, &second_project, second_run).await?.as_deref() == Some("success")
        {
            return Ok(());
        }
    }
    Err(format!(
        "expected both runs to succeed, got {} and {}",
        owner::inspect(pool, &first_project, first_run).await?,
        owner::inspect(pool, &second_project, second_run).await?
    )
    .into())
}

#[tokio::test]
async fn lost_lease_is_dropped_and_owner_cannot_save() -> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = include_str!("../../../scarlett-flow/examples/branching.yaml");
    let run = owner::start_yaml(pool, "lost-lease", "lost", source, json!({})).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "lost-owner".into(),
        "lost-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard_id).await?);
    let lease = super::lease(pool, run, "lost-owner").await?;
    super::expire(pool, shard_id).await?;
    let replacement = shard::claim(pool, shard_id, "replacement-owner", &[1], 30_000)
        .await?
        .ok_or("replacement claim missing")?;
    assert_ne!(replacement.lease_no, lease.lease_no);
    assert_eq!(
        shard::renew_outcome(
            pool,
            &ShardLease { shard: shard_id, lease_no: lease.lease_no, owner: "lost-owner".into() },
            30_000,
        )
        .await?,
        shard::RenewOutcome::Lost
    );
    assert!(!driver.renew().await?);
    assert!(runs::view(pool, &ShardLease { shard: shard_id, lease_no: lease.lease_no, owner: "lost-owner".into() }, run).await?.is_none());
    assert!(!turn::save(
        pool,
        &lease,
        &Save {
            applied: Vec::new(),
            rejected: Vec::new(),
            records: vec![Record {
                origin: "host".into(),
                body: "{}".into(),
            }],
            steps: Vec::new(),
            timers: Vec::new(),
            scopes: Vec::new(),
            signals: Vec::new(),
            finish: None,
            restart: None,
            reserve: 0,
            reservations: Vec::new(),
            snapshot: None,
            local: Vec::new(),
            completed: Vec::new(),
            fired: Vec::new(),
        },
    )
    .await?);
    Ok(())
}

#[tokio::test]
async fn busy_renewal_past_lease_lifetime_drops_only_that_shard()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let (first_project, second_project) = distinct_projects()?;
    let source = include_str!("../../../scarlett-flow/examples/branching.yaml");
    let first_run = owner::start_yaml(pool, &first_project, "stale-busy", source, json!({})).await?;
    let second_run = owner::start_yaml(pool, &second_project, "stale-busy", source, json!({})).await?;
    let first_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(first_run)
        .fetch_one(pool)
        .await?;
    let second_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(second_run)
        .fetch_one(pool)
        .await?;
    assert_ne!(first_shard, second_shard);
    let mut driver = Owner::new(
        pool.to_owned(),
        "stale-busy-owner".into(),
        "stale-busy-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(first_shard).await?);
    assert!(driver.claim(second_shard).await?);
    let first_no = lease_no(pool, first_shard).await?;
    let second_no = lease_no(pool, second_shard).await?;
    sqlx::query(
        "UPDATE flow.shard SET lease_until = clock_timestamp() + interval '1 second' WHERE shard = $1",
    )
    .bind(first_shard)
    .execute(pool)
    .await?;
    let guard = lock_shard(pool, first_shard).await?;
    assert_eq!(
        shard::renew_outcome(
            pool,
            &ShardLease { shard: first_shard, lease_no: first_no, owner: "stale-busy-owner".into() },
            30_000,
        )
        .await?,
        shard::RenewOutcome::Busy
    );
    assert!(driver.renew().await?);
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    drop(guard);
    assert!(!driver.renew().await?);
    let first_live: bool = sqlx::query_scalar(
        "SELECT COALESCE(lease_until > clock_timestamp(), false) FROM flow.shard WHERE shard = $1",
    )
    .bind(first_shard)
    .fetch_one(pool)
    .await?;
    assert!(!first_live);
    assert_eq!(
        shard::renew_outcome(
            pool,
            &ShardLease { shard: second_shard, lease_no: second_no, owner: "stale-busy-owner".into() },
            30_000,
        )
        .await?,
        shard::RenewOutcome::Renewed
    );
    Ok(())
}
