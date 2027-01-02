use super::*;

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_requester_cannot_raise_the_limit_or_unblock_its_own_work() -> TestResult {
    factory_schema::with_factory_pool("costownerdecision", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "blocked", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let pending = approval(&pool, &identity, project, 200, Timestamp::now()).await?;
        fail_for_approval(&pool, &identity).await?;
        let mut tx = pool.begin().await?;
        let denied = approve_approval(
            &mut tx,
            work_item_funding::ORG,
            project,
            pending.approval_id,
            super::super::REQUESTER,
            pending.revision,
            "requester-decision",
            "request-hash",
        ).await;
        assert!(matches!(denied, Err(CostError::NotOwner)));
        tx.rollback().await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!((snapshot.limit_amount, snapshot.remaining), (GRANT, Some(0)));
        let mut tx = pool.begin().await?;
        let decision = approve_approval(
            &mut tx,
            work_item_funding::ORG,
            project,
            pending.approval_id,
            OWNER,
            pending.revision,
            "owner-decision",
            "request-hash",
        ).await?;
        tx.commit().await?;
        assert_eq!(decision.approval.status, "approved");
        assert_eq!(decision.approval.requested_limit, 200);
        Ok(())
    }).await
}
