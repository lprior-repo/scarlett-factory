use super::*;
use scarlett_runtime::pg::cost_control::get_budget;
use scarlett_runtime::pg::cost_provider_calls::{
    mark_provider_call_unknown_in, settle_provider_call_in,
};

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn mid_and_smart_daily_limits_are_independent_and_ignore_unknown_prices() -> TestResult {
    factory_schema::with_factory_pool("agentdailycaps", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        let mut ctx = context(project);
        ctx.at = "2026-12-30T23:59:00Z".parse()?;
        for (n, tier) in [(2, "mid"), (3, "smart")] {
            ctx.tier = tier;
            let budget_id = budget(&pool, n, project, tier, "calls", 2).await?;
            let AgentCallAuthorization::Reserved(call) =
                begin_agent_call(&pool, ctx, CallCost::Unknown, None).await?
            else {
                return Err("call was not reserved against the daily limit".into());
            };
            settle_agent_call(&pool, call.call_id, None, ctx.at).await?;
            settle_agent_call(&pool, call.call_id, Some(100), ctx.at).await?;
            begin_agent_call(&pool, ctx, CallCost::Unknown, None).await?;
            assert!(matches!(
                begin_agent_call(&pool, ctx, CallCost::Unknown, None).await,
                Err(FundingError::CostControl(CostError::LimitExceeded))
            ));
            let mut tx = pool.begin().await?;
            let snapshot = get_budget(&mut tx, ORG, project, budget_id, ctx.at).await?;
            tx.rollback().await?;
            assert_eq!((snapshot.spent, snapshot.reserved, snapshot.remaining), (Some(1), 1, Some(0)));
        }
        ctx.at = "2026-12-31T00:00:00Z".parse()?;
        for tier in ["smart", "mid"] {
            ctx.tier = tier;
            assert!(matches!(
                begin_agent_call(&pool, ctx, CallCost::Unknown, None).await?,
                AgentCallAuthorization::Reserved(_)
            ));
        }
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn known_and_unknown_provider_charges_both_consume_the_daily_call_limit() -> TestResult {
    factory_schema::with_factory_pool("providerdailycaps", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        let at = "2026-12-30T12:00:00Z".parse()?;
        let budget_id = budget(&pool, 2, project, "mid", "calls", 3).await?;
        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO factory_cost_calls \
             (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number, \
              org_id,project_id,role,tier,requested_at,expires_at,cap,state,external_reference) \
             SELECT gen_random_uuid(),$1,$2,1,1,number,$3,$4,'worker','mid', \
                    '2026-12-30T12:00:00Z','2027-01-06T12:00:00Z',1,'reserved',reference \
             FROM (VALUES (1,'known'),(2,'unknown')) AS calls(number,reference)",
        )
        .bind(budget_id)
        .bind(id(3))
        .bind(ORG)
        .bind(project)
        .execute(&mut *tx)
        .await?;
        let mut identity = work_item_funding::identity(&id(3).to_string(), 1, 1);
        identity.org_id = ORG.into();
        identity.factory_project_id = id(4).to_string();
        settle_provider_call_in(&mut tx, &identity, "known", 235, true).await?;
        let other = get_budget(&mut tx, ORG, project, budget_id, at).await?;
        assert_eq!((other.spent, other.reserved), (Some(0), 2));
        identity.factory_project_id = project.to_string();
        settle_provider_call_in(&mut tx, &identity, "known", 235, true).await?;
        mark_provider_call_unknown_in(&mut tx, &identity, "unknown").await?;
        settle_provider_call_in(&mut tx, &identity, "unknown", 300, true).await?;
        let report = get_budget(&mut tx, ORG, project, budget_id, at).await?;
        assert_eq!((report.spent, report.reserved, report.remaining), (Some(2), 0, Some(1)));
        tx.commit().await?;
        let ctx = AgentCallCostContext { at, ..context(project) };
        begin_agent_call(&pool, ctx, CallCost::Unknown, None).await?;
        assert!(matches!(
            begin_agent_call(&pool, ctx, CallCost::Unknown, None).await,
            Err(FundingError::CostControl(CostError::LimitExceeded))
        ));
        Ok(())
    })
    .await
}
