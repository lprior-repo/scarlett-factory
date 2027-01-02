use chrono::{DateTime, Utc};

use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{ApiRunError, RunTiming, start, timing};

#[tokio::test]
async fn timing_reads_the_stored_start_end_and_workflow() -> TestResult {
    let pool = pool().await?;
    let project = scope("demo")?;
    let created = start(&pool, &project, request("timing", "Timing")).await?;
    let started: DateTime<Utc> =
        sqlx::query_scalar("SELECT created_at FROM flow.run WHERE run_id = $1")
            .bind(created.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        timing(&pool, &project, created.id).await?,
        RunTiming {
            started_at: started,
            finished_at: None,
            workflow: Some("done".to_owned()),
        }
    );
    let finished: DateTime<Utc> =
        DateTime::parse_from_rfc3339("2030-01-02T03:04:05Z")?.with_timezone(&Utc);
    sqlx::query(
        "UPDATE flow.run SET status = 'success', result = decode('00', 'hex'), finished_at = $2
         WHERE run_id = $1",
    )
    .bind(created.id)
    .bind(finished)
    .execute(&pool)
    .await?;
    assert_eq!(
        timing(&pool, &project, created.id).await?.finished_at,
        Some(finished)
    );
    assert_eq!(
        timing(&pool, &project, uuid::Uuid::new_v4()).await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(
        timing(&pool, &scope("other")?, created.id).await,
        Err(ApiRunError::NotFound)
    );
    Ok(())
}
