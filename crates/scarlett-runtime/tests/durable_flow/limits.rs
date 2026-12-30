use scarlett_runtime::flow::store::{codec, history, turn, types::*};
use sqlx::{PgPool, Row};

const MAX_LOG_BYTES: i64 = 64 * 1024 * 1024;

async fn leased(pool: &PgPool, key: &str, owner: &str) -> Result<Lease, sqlx::Error> {
    let run_id = crate::seed_run(pool, "limits", key, "{}", 1, "{}", None).await?;
    super::lease(pool, run_id, owner).await
}

async fn pending_id(pool: &PgPool, lease: &Lease) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await
}

fn save_with_record(id: i64, body: String) -> Save {
    Save {
        applied: vec![id],
        records: vec![Record {
            origin: "host".into(),
            body,
        }],
        ..Save::default()
    }
}

#[tokio::test]
#[ignore]
async fn record_bytes_exact_fit_is_accepted() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "record-exact", "limits-exact").await?;
    let id = pending_id(pool, &lease).await?;
    let prior = Record {
        origin: "engine".into(),
        body: "{\"prior\":true}".into(),
    };
    let body = "{\"value\":\"é\"}".to_owned();
    let prior_bytes = codec::encode(std::slice::from_ref(&prior))?;
    let body_bytes = codec::encode(&[Record {
        origin: "host".into(),
        body: body.clone(),
    }])?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 0, 1, $2)",
    )
    .bind(lease.run_id)
    .bind(prior_bytes)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE flow.run SET log_bytes = $1, next_seq = 1 WHERE run_id = $2")
        .bind(MAX_LOG_BYTES - body_bytes.len() as i64)
        .bind(lease.run_id)
        .execute(pool)
        .await?;
    let mut lease = lease;
    lease.next_seq = 1;

    assert!(turn::save(pool, &lease, &save_with_record(id, body)).await?);
    let row = sqlx::query("SELECT log_bytes, next_seq FROM flow.run WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i64, _>("log_bytes")?, MAX_LOG_BYTES);
    assert_eq!(row.try_get::<i64, _>("next_seq")?, 2);
    let row = sqlx::query(
        "SELECT first_seq, count, body FROM flow.record WHERE run_id = $1 AND first_seq = 1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<i64, _>("first_seq")?, 1);
    assert_eq!(row.try_get::<i32, _>("count")?, 1);
    assert_eq!(
        row.try_get::<Vec<u8>, _>("body")?,
        codec::encode(&[Record {
            origin: "host".into(),
            body: "{\"value\":\"é\"}".into(),
        }])?
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn record_bytes_over_limit_rolls_back_without_consuming_inbox() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "record-over", "limits-over").await?;
    let id = pending_id(pool, &lease).await?;
    let prior = Record {
        origin: "engine".into(),
        body: "{\"prior\":true}".into(),
    };
    let body = "{\"value\":\"é\"}".to_owned();
    let prior_bytes = codec::encode(std::slice::from_ref(&prior))?;
    let body_bytes = codec::encode(&[Record {
        origin: "host".into(),
        body: body.clone(),
    }])?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 0, 1, $2)",
    )
    .bind(lease.run_id)
    .bind(prior_bytes)
    .execute(pool)
    .await?;
    let initial_log_bytes = MAX_LOG_BYTES - body_bytes.len() as i64 + 1;
    sqlx::query("UPDATE flow.run SET log_bytes = $1, next_seq = 1 WHERE run_id = $2")
        .bind(initial_log_bytes)
        .bind(lease.run_id)
        .execute(pool)
        .await?;
    let mut lease = lease;
    lease.next_seq = 1;

    assert!(
        turn::save(pool, &lease, &save_with_record(id, body))
            .await
            .is_err()
    );
    let row = sqlx::query("SELECT log_bytes, next_seq FROM flow.run WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i64, _>("log_bytes")?, initial_log_bytes);
    assert_eq!(row.try_get::<i64, _>("next_seq")?, 1);
    let prior_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.record WHERE run_id = $1 AND first_seq = 0 AND count = 1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(prior_count, 1);
    let pending: bool = sqlx::query_scalar(
        "SELECT applied_at IS NULL FROM flow.inbox WHERE run_id = $1 AND inbox_id = $2",
    )
    .bind(lease.run_id)
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert!(pending);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn record_count_100000_is_accepted() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "record-count-fit", "limits-count-fit").await?;
    let id = pending_id(pool, &lease).await?;
    let body = "{\"value\":1}".to_owned();
    sqlx::query("UPDATE flow.run SET log_bytes = 0, next_seq = 99999 WHERE run_id = $1")
        .bind(lease.run_id)
        .execute(pool)
        .await?;
    let mut lease = lease;
    lease.next_seq = 99999;
    sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 0, 99999, $2)")
        .bind(lease.run_id)
        .bind(codec::encode(&[Record { origin: "engine".into(), body: "{}".into() }])?)
        .execute(pool)
        .await?;
    assert!(turn::save(pool, &lease, &save_with_record(id, body)).await?);
    let next: i64 = sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(next, 100000);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn record_count_over_100000_is_rejected_without_consuming_inbox() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "record-count-over", "limits-count-over").await?;
    let id = pending_id(pool, &lease).await?;
    sqlx::query("UPDATE flow.run SET log_bytes = 0, next_seq = 100000 WHERE run_id = $1")
        .bind(lease.run_id)
        .execute(pool)
        .await?;
    let mut lease = lease;
    lease.next_seq = 100000;
    sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 0, 100000, $2)")
        .bind(lease.run_id)
        .bind(codec::encode(&[Record { origin: "engine".into(), body: "{}".into() }])?)
        .execute(pool).await?;
    assert!(
        turn::save(pool, &lease, &save_with_record(id, "{\"value\":1}".into()))
            .await
            .is_err()
    );
    let pending: bool = sqlx::query_scalar(
        "SELECT applied_at IS NULL FROM flow.inbox WHERE run_id = $1 AND inbox_id = $2",
    )
    .bind(lease.run_id)
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert!(pending);
    Ok(())
}
fn json_with_bytes(target: usize) -> String {
    let prefix = "{\"data\":\"";
    let suffix = "\"}";
    format!(
        "{prefix}{}{suffix}",
        "x".repeat(target - prefix.len() - suffix.len())
    )
}

#[tokio::test]
#[ignore]
async fn graph_source_exactly_one_mib_round_trips_through_history() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = json_with_bytes(1024 * 1024);
    let run_id = crate::seed_run(pool, "limits-graph", "exact", &graph, 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "limits-graph-owner").await?;
    let (loaded_graph, _) = history::load(pool, &lease).await?;
    assert_eq!(loaded_graph, graph);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn graph_source_over_one_mib_is_rejected_without_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = json_with_bytes(1024 * 1024 + 1);
    assert!(
        crate::seed_run(pool, "limits-graph", "over", &graph, 1, "{}", None)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = 'limits-graph' AND start_key = 'over'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn oversized_record_body_is_rejected_without_partial_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "record-payload", "limits-payload").await?;
    let id = pending_id(pool, &lease).await?;
    let body = format!("{{\"value\":\"{}\"}}", "x".repeat(256 * 1024));

    assert!(
        turn::save(pool, &lease, &save_with_record(id, body))
            .await
            .is_err()
    );
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(records, 0);
    let pending: bool = sqlx::query_scalar(
        "SELECT applied_at IS NULL FROM flow.inbox WHERE run_id = $1 AND inbox_id = $2",
    )
    .bind(lease.run_id)
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert!(pending);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn active_step_cap_is_rejected_without_partial_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "active-cap", "limits-active").await?;
    let id = pending_id(pool, &lease).await?;
    let steps = (0..=1000)
        .map(|firing| QueuedStep {
            firing,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        })
        .collect();
    let save = Save {
        applied: vec![id],
        steps,
        ..Save::default()
    };

    assert!(turn::save(pool, &lease, &save).await.is_err());
    let steps: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(steps, 0);
    let pending: bool = sqlx::query_scalar(
        "SELECT applied_at IS NULL FROM flow.inbox WHERE run_id = $1 AND inbox_id = $2",
    )
    .bind(lease.run_id)
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert!(pending);
    Ok(())
}
