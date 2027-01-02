use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_bets_report_measured_verdicts_and_return_only_landed_refutes(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql(include_str!("../../../../../migrations/whole-schema-work-items.sql")).execute(&pool).await?;
    sqlx::raw_sql("INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind)
      VALUES (gen_random_uuid(),'org','p1','work','backlog',0,'Backlog','resting');
      INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
      SELECT gen_random_uuid(),'org','p1',item,'work','[]','[]','{}',jsonb_build_object('objectiveId','delivery','keyResultId','success','hypothesis','Improve reliability'),'owner','2026-12-21','2026-12-21'
      FROM (VALUES ('confirmed'),('partial'),('refuted'),('inconclusive'),('not-landed')) cards(item);
      INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,costs_complete,landed_at)
      SELECT 'org','p1',item,gen_random_uuid(),'merge',1,true,'2026-12-22T15:00Z'
      FROM (VALUES ('confirmed'),('partial'),('refuted'),('inconclusive'),('refuted')) cards(item);
      INSERT INTO factory_goal_outcome_samples (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value,sampled_at,baseline_commit_id,expected_delta,budget_met)
      SELECT 'org','p1','delivery','success',item,commit_id,measure,'2026-12-22T16:00Z',base,expected,budget
      FROM (VALUES ('confirmed','parent',60,NULL,NULL,NULL),('confirmed','merge',75,'parent',10,true),
                   ('partial','parent',60,NULL,NULL,NULL),('partial','merge',68,'parent',10,true),
                   ('refuted','parent',60,NULL,NULL,NULL),('refuted','merge',59,'parent',10,true),
                   ('not-landed','parent',60,NULL,NULL,NULL),('not-landed','merge',59,'parent',10,true)) samples(item,commit_id,measure,base,expected,budget);")
      .execute(&pool).await?;
    let dir = tempfile::tempdir()?;
    let goals = dir.path().join("goals.json");
    std::fs::write(&goals,json!({"objectives":[{"id":"delivery","factory_project_id":"p1","domain":"core","title":"Delivery","since":"2026-12-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    use scarlett_runtime::goals::hypothesis_work::sweep;
    tokio::try_join!(sweep(&pool,&goals,"org","p1"),sweep(&pool,&goals,"org","p1"))?;
    let tickets: Vec<(String, serde_json::Value)> = sqlx::query_as("SELECT stages->>0,metadata FROM factory_board_items WHERE metadata ? 'diagnosedWorkItem'")
      .fetch_all(&pool).await?;
    let [(stage, diagnosis)] = tickets.as_slice() else { return Err(format!("expected one diagnosis, got {tickets:?}").into()); };
    assert_eq!(stage, "backlog");
    assert_eq!(diagnosis["diagnosedWorkItem"], "refuted");
    assert_eq!(diagnosis["objectiveId"], "delivery");
    assert_eq!(diagnosis["keyResultId"], "success");
    assert_eq!(diagnosis["startTier"], "smart");
    let question = diagnosis["hypothesis"].as_str().ok_or("expected JSON string")?;
    assert!(question.contains("merge") && question.contains("code, contract, or hypothesis"));
    let activity = read(&pool,None,None).await?.bets;
    assert_eq!((activity.confirmed,activity.partial,activity.refuted,activity.inconclusive), (1,1,1,1));
    assert!(activity.returned.is_empty());
    sqlx::query("UPDATE factory_board_items SET created_at='2026-12-23T18:00Z' WHERE metadata ? 'diagnosedWorkItem'")
      .execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let next = report(&pool,None,"org","p1",None,(at("2026-12-24T20:00:00Z"),&zone)).await?.bets;
    assert_eq!(next.returned, ["refuted"]);
    assert_eq!(next.refuted, 0);
    Ok(())
}
