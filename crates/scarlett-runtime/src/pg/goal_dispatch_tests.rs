use super::*;
use serde_json::json;
use uuid::Uuid;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn live_dispatch_claims_a_mixed_goal_batch_before_fifo(pool: PgPool) -> sqlx::Result<()> {
    for ddl in [
        include_str!("../../../../migrations/whole-schema-scarlett.sql"),
        include_str!("../../../../migrations/whole-schema-boards.sql"),
        include_str!("../../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../../migrations/0567-planning-deferrals.sql"),
    ] { sqlx::raw_sql(ddl).execute(&pool).await?; }
    let file: scarlett_core::goals::GoalsFile = serde_json::from_value(json!({"objectives":[{
        "id":"delivery","title":"Delivery","factory_project_id":"project","since":"2000-01-01T00:00:00Z",
        "domain":"platform","planning_capacity":2,"key_results":[]
    }]})).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    for (ordinal,kind) in [(1,"feature"),(2,"feature"),(3,"debt")] {
        let id = Uuid::from_u64_pair(0,ordinal);
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
            VALUES ($1,'org','project',$1::uuid::text,'[]','[]','{}',$2,'owner',now(),now())").bind(id)
            .bind(json!({"objectiveId":"delivery","flowItem":kind,"planType":"planned"})).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at)
            VALUES ($1,'org','project','eval',$1::uuid::text,$1::uuid::text,'[]','{"type":"invokeSkill"}','pending',0,to_timestamp(0),to_timestamp($2),to_timestamp($2))"#)
            .bind(id).bind(ordinal as f64).execute(&pool).await?;
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let lease = CycleLease { owner_id:"fixture",now_ms,lease_expires_at_ms:now_ms+30_000 };
    let limits = DispatchLimits { max_in_flight:3,max_interactive_in_flight:1 };
    let claims = claim_configured_cycle(&pool,lease,SlotsInUse::default(),limits,ClaimAudience::Organization("org"),ClaimScope::All,Some(&file)).await?;
    let order: Vec<_> = claims.decisions.iter().map(|decision| decision.row.id.clone()).collect();
    assert_eq!(order,vec![Uuid::from_u64_pair(0,3).to_string(),Uuid::from_u64_pair(0,1).to_string()]);
    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM factory_deferred_decisions WHERE id=$1")
        .bind(Uuid::from_u64_pair(0,2)).fetch_one(&pool).await?;
    assert_eq!(attempts,0);
    Ok(())
}
