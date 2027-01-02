use super::*;

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn committed_budget_updates_preserve_prior_limits() -> TestResult {
    factory_schema::with_factory_pool("budgethistory", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 100).await?;
        let revision: i64 = sqlx::query_scalar("SELECT revision FROM factory_cost_project_state WHERE org_id=$1 AND project_id=$2")
            .bind(work_item_funding::ORG).bind(project).fetch_one(&pool).await?;
        let mut tx = pool.begin().await?;
        scarlett_runtime::pg::cost_control::update_budget(&mut tx, work_item_funding::ORG, project, budget.id, OWNER, revision, 200, Timestamp::now()).await?;
        tx.commit().await?;
        let values: Vec<(i64, i64)> = sqlx::query_as("SELECT revision,limit_amount FROM factory_cost_budget_history WHERE org_id=$1 AND project_id=$2 AND budget_id=$3 ORDER BY revision")
            .bind(work_item_funding::ORG).bind(project).bind(budget.id).fetch_all(&pool).await?;
        assert_eq!(values, vec![(1, 100), (2, 200)]);
        Ok(())
    }).await
}
