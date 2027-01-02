use super::*;
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
async fn monthly_review_reports_unrepresentable_previous_month() {
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused").unwrap();
    let file = GoalsFile { objectives: Vec::new(), improvement_share_percent: 20, project_performance_budgets: Default::default() };
    let result = monthly_goals(&pool, Some(&file), "org", "project", NaiveDate::MIN, &Utc).await;
    assert!(matches!(result, Err(GoalReadError::InvalidReportingPeriod)));
    let absent = monthly_goals(&pool, None, "org", "project", NaiveDate::MIN, &Utc).await.unwrap();
    assert!(absent.is_none());
}
