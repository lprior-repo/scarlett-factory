use super::{TestResult, complete, complete_attempts, pool, scope, stages};
use scarlett_runtime::api_runs::ApiRunError;

#[tokio::test]
async fn context_window_distinguishes_stored_usage_zero_and_missing_counts() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-context")?;
    let run = complete(&pool, &project, Some("window-model")).await?;
    let read = || stages::context_window(&pool, &project, run, "summarize@1");
    let window = read().await?.ok_or("missing stage")?;
    assert_eq!(window["available"], true);
    assert_eq!(window["input_tokens"], 17);
    assert_eq!(window["provider"], "embedded-router");
    assert_eq!(window["model"], "window-model");
    assert_eq!(window["staleness"], "stored");
    assert!(window["generated_at"].is_string());
    assert!(window["context_window_tokens"].is_null());
    for input in [Some(0_i64), None] {
        let updated = sqlx::query(
            "UPDATE flow.model_receipt r SET input_tokens = $1, cached_input_tokens = 0
             FROM flow.run f WHERE r.run_id = $2 AND f.run_id = r.run_id AND f.project_id = $3",
        )
        .bind(input)
        .bind(run)
        .bind(project.project())
        .execute(&pool)
        .await?;
        assert_eq!(updated.rows_affected(), 1);
        let window = read().await?.ok_or("missing stage")?;
        assert_eq!(window["available"], input.is_some());
        assert_eq!(window["input_tokens"].as_i64(), input);
        if input.is_none() {
            assert_eq!(window["unavailable_reason"], "not_observed");
        }
    }
    assert!(stages::context_window(&pool, &project, run, "summarize@2").await?.is_none());
    let other = scope("other-project")?;
    assert_eq!(stages::context_window(&pool, &other, run, "summarize@1").await, Err(ApiRunError::NotFound));
    Ok(())
}

#[tokio::test]
async fn context_window_uses_one_attempt_without_summing_retries() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-context-retry")?;
    let run = complete_attempts(&pool, &project, &[Some("previous-model"), Some("current-model")]).await?;
    let window = stages::context_window(&pool, &project, run, "summarize@1")
        .await?
        .ok_or("missing stage")?;
    assert_eq!(window["available"], true);
    assert_eq!(window["model"], "current-model");
    assert_eq!(window["input_tokens"], 17);
    Ok(())
}
