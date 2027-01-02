use super::*;

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn product_call_cap_is_shared_across_work_items() -> TestResult {
    factory_schema::with_factory_pool("productcalls", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let calls = create_test_budget_unit(&pool, 2, project, "calls", "mid", 1).await?;
        let first = start(&pool, 10, project, "tried-first", 500).await?;
        let second = start(&pool, 20, project, "tried-second", 500).await?;
        for identity in [&first, &second] {
            funded(&pool, identity, project, Uuid::nil()).await?;
        }
        let mut tx = pool.begin().await?;
        let ticket = reserve_next_call_in(&mut tx, &first, 10, "provider", "model", "scope").await?;
        settle_call_in(&mut tx, &ticket.ticket_id, 5).await?;
        tx.commit().await?;
        let mut tx = pool.begin().await?;
        assert!(matches!(reserve_next_call_in(&mut tx, &second, 10, "provider", "model", "scope").await,
            Err(FundingError::CostControl(CostError::LimitExceeded))));
        tx.rollback().await?;
        let snapshot = budget_snapshot(&pool, project, calls.id).await?;
        assert_eq!(snapshot.spent, Some(1));
        assert_eq!(snapshot.remaining, Some(0));
        Ok(())
    }).await
}
