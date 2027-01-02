use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{Action, ApiRunError, apply, get, start};

async fn inbox(pool: &sqlx::PgPool, run: uuid::Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn cancel_and_kill_go_through_the_owner_api() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    let before = inbox(&pool, run.id).await?;
    assert!(apply(&pool, &scope, run.id, Action::Cancel, "req-1").await?);
    assert!(!apply(&pool, &scope, run.id, Action::Cancel, "req-1").await?);
    assert!(apply(&pool, &scope, run.id, Action::Kill, "req-2").await?);
    assert_eq!(inbox(&pool, run.id).await? - before, 2);
    assert_eq!(get(&pool, &scope, run.id).await?.id, run.id);
    Ok(())
}

#[tokio::test]
async fn request_ids_are_validated() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    assert_eq!(
        apply(&pool, &scope, run.id, Action::Cancel, "").await,
        Err(ApiRunError::Invalid("request_id"))
    );
    assert_eq!(
        apply(&pool, &scope, run.id, Action::Cancel, &"r".repeat(257)).await,
        Err(ApiRunError::TooLarge("request_id"))
    );
    Ok(())
}
