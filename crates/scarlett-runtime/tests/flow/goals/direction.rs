use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn decreasing_target_reports_an_overrun(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    start(&pool, "a", "card", T + 1).await;
    end(&pool, "a", "card", T + 2, "complete").await;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("goals.json");
    let document = json!({"objectives": [{
        "id": "o", "factory_project_id": "p1", "title": "Reduce",
        "domain": "core", "since": DateTime::from_timestamp_millis(T).ok_or("invalid fixture timestamp")?,
        "stretch": true, "budget_share": 0.25,
        "key_results": [{"id": "k", "metric": "run_success", "baseline": 80,
            "target_percent": 50, "direction": "decrease"}]
    }]});
    std::fs::write(&path, document.to_string())?;
    let result = report(&pool, &path, "org", "p1").await?;
    let kr = &result.goals[0].key_results[0];
    assert_eq!(kr.current_percent, Some(100.0));
    assert_eq!(kr.baseline, Some(80.0));
    assert_eq!(kr.direction, Some(scarlett_core::goals::GoalDirection::Decrease));
    assert!((kr.progress_percent.ok_or("expected goal progress percent")? + 200.0 / 3.0).abs() < 1e-9);
    assert!(kr.controller_action.is_some());
    end(&pool, "b", "second", T + 3, "error").await;
    let updated = report(&pool, &path, "org", "p1").await?;
    let kr = &updated.goals[0].key_results[0];
    assert_eq!(kr.current_percent, Some(50.0));
    assert_eq!(kr.progress_percent, Some(100.0));
    assert!(kr.controller_action.is_none());
    Ok(())
}
