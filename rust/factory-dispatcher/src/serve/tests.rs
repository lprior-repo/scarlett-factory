use std::time::Duration;

use sqlx::PgPool;
use tokio::time::Instant;

use super::while_pending;

#[tokio::test]
async fn expired_claim_cancels_the_handler_even_when_renewal_stalls() {
    let handler = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        42
    };
    let outcome = while_pending(
        handler,
        Duration::from_millis(1),
        Instant::now() + Duration::from_millis(15),
        std::future::pending::<Option<Instant>>,
    )
    .await;
    assert_eq!(outcome, None);
}

#[tokio::test]
async fn failed_renewal_stops_the_handler_before_expiry() {
    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        while_pending(
            std::future::pending::<()>(),
            Duration::from_millis(1),
            Instant::now() + Duration::from_secs(10),
            || async { None },
        ),
    )
    .await;
    assert!(matches!(outcome, Ok(None)));
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn handler_completes_while_heartbeat_waits_on_its_pending_row()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = PgPool::connect(&url).await?;
    let mut setup = pool.acquire().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *setup)
        .await?;
    let table = format!("kickoff_heartbeat_{pid}");
    sqlx::query(&format!(
        "CREATE TABLE {table} (id int PRIMARY KEY, settled bool NOT NULL)"
    ))
    .execute(&mut *setup)
    .await?;
    let check = exercise_row_lock(&pool, &table).await;
    let cleanup = sqlx::query(&format!("DROP TABLE {table}"))
        .execute(&mut *setup)
        .await;
    check?;
    cleanup?;
    Ok(())
}

async fn exercise_row_lock(
    pool: &PgPool,
    table: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    sqlx::query(&format!("INSERT INTO {table} VALUES (1, false)"))
        .execute(pool)
        .await?;
    let mut tx = pool.begin().await?;
    let lock = format!("SELECT pg_backend_pid() FROM {table} WHERE id=1 FOR UPDATE");
    let pid: i32 = sqlx::query_scalar(&lock).fetch_one(&mut *tx).await?;
    let finish = async {
        for _ in 0..150 {
            let renewal_is_waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(pool)
            .await?;
            if renewal_is_waiting {
                sqlx::query(&format!("UPDATE {table} SET settled = true WHERE id=1"))
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(false)
    };
    let renew = || async {
        sqlx::query(&format!("UPDATE {table} SET settled = settled WHERE id=1"))
            .execute(pool)
            .await
            .ok()?;
        Some(Instant::now() + Duration::from_secs(4))
    };
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        while_pending(
            finish,
            Duration::from_millis(10),
            Instant::now() + Duration::from_secs(3),
            renew,
        ),
    )
    .await?
    .transpose()?;
    assert_eq!(result, Some(true));
    let settled: bool = sqlx::query_scalar(&format!("SELECT settled FROM {table} WHERE id=1"))
        .fetch_one(pool)
        .await?;
    assert!(settled);
    Ok(())
}
