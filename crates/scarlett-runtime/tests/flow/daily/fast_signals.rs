use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_flow_quality_counts_first_gate_and_upward_escalation(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,outcome)
        SELECT id,kind,at::timestamptz,'org',project,item,id,role,outcome FROM (VALUES
          ('old-start','run_start','2026-12-21T15:00Z','p1','old','work',NULL),
          ('old-gate','run_end','2026-12-21T16:00Z','p1','old','gate','complete'),
          ('a-start','run_start','2026-12-22T15:00Z','p1','a','work',NULL),
          ('a-gate','run_end','2026-12-22T16:00Z','p1','a','gate','complete'),
          ('b-start','run_start','2026-12-22T15:00Z','p1','b','work',NULL),
          ('b-gate1','run_end','2026-12-22T16:00Z','p1','b','gate','error'),
          ('b-gate2','run_end','2026-12-22T17:00Z','p1','b','gate','complete'),
          ('foreign','run_end','2026-12-22T16:00Z','p2','a','gate','error')
        ) AS v(id,kind,at,project,item,role,outcome);
        INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,detail)
        VALUES ('a-retry','run_start','2026-12-22T17:00Z','org','p1','a','retry','work',jsonb_build_object('tier','exploring')),
               ('b-other','run_start','2026-12-22T17:00Z','org','p2','b','other','work',jsonb_build_object('tier','escalated'));
        INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,costs_complete,landed_at,starting_tier,landing_tier)
        SELECT 'org','p1',item,gen_random_uuid(),'sha',1,true,landed,start_tier,end_tier FROM (VALUES
          ('old','2026-12-21T17:00Z'::timestamptz,'mid','base'),('a','2026-12-22T18:00Z','cheap','base'),('b','2026-12-22T19:00Z','cheap','base')
        ) AS v(item,landed,start_tier,end_tier);").execute(&pool).await?;
    let value = read(&pool, None, None).await?.flow_quality;
    assert_eq!((value.first_pass.previous,value.first_pass.value), (Some(100.0),Some(50.0)));
    assert_eq!((value.escalation.previous,value.escalation.value), (Some(0.0),Some(50.0)));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_decisions_are_pending_at_the_requested_cutoff(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let project = uuid::Uuid::new_v4();
    let budget = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO factory_cost_budgets (id,org_id,project_id,owner_id,goal_id,tier,unit,period,limit_amount)
          VALUES ($1,'org',$2,'owner','delivery','smart','calls','weekly',20),
                 (gen_random_uuid(),'org',$2,'owner','delivery','cheap','milliGpuHours','weekly',40000)")
        .bind(budget).bind(project).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_cost_approvals (id,org_id,project_id,budget_id,owner_id,requested_by,current_limit,requested_limit,blocked_work_item_ids,reason,status,created_at,decided_at)
          VALUES (gen_random_uuid(),'org',$1,$2,'owner','worker',20,30,jsonb_build_array('a','b'),'budget','approved','2026-12-22T16:00Z','2026-12-23T16:00Z'),
                 (gen_random_uuid(),'org',$1,$2,'owner','worker',20,90,'[]','budget','dismissed','2026-12-21T16:00Z','2026-12-22T16:00Z')")
        .bind(project).bind(budget).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_agent_calls (id,call_id,budget_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,state,actual,actual_at,settled_at)
        SELECT gen_random_uuid(),gen_random_uuid(),$1,'org',$2,'agent',n::text,'work','smart','provider','model','2026-12-22T12:00Z','settled',1,
          '2026-12-23T12:00Z'::timestamptz + CASE WHEN n<=10 THEN interval '6 hours' ELSE interval '0 hours' END,
          '2026-12-23T12:00Z'::timestamptz + CASE WHEN n<=10 THEN interval '6 hours' ELSE interval '0 hours' END FROM generate_series(1,16) n")
        .bind(budget).bind(project).execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let report = report(&pool,None,"org",&project.to_string(),None,(at("2026-12-23T20:00:00Z"),&zone)).await?;
    assert_eq!(report.decisions.pending_budgets.len(),1);
    assert_eq!(report.decisions.pending_budgets[0].increase,10);
    assert_eq!(report.decisions.pending_budgets[0].blocked_items,2);
    let signal = report.budget_signals.iter().find(|row| row.unit == "calls").ok_or("missing unit row")?;
    let gpu = report.budget_signals.iter().find(|row| row.unit == "milliGpuHours").ok_or("missing unit row")?;
    assert_eq!((gpu.state.as_str(),gpu.spent,gpu.limit), ("unknown",None,40000));
    assert_eq!((signal.state.as_str(),signal.spent,signal.limit),("near_limit",Some(16),20));
    assert_eq!(signal.change,Some(10));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_main_health_preserves_red_onset_until_a_scoped_pass(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
      VALUES (gen_random_uuid(),'org','p1','a','alpha','[]','[]','{}',jsonb_build_object('repoArea','backend'),'owner','2026-12-01','2026-12-01'),
             (gen_random_uuid(),'org','p1','b','beta','[]','[]','{}',jsonb_build_object('repoArea','frontend'),'owner','2026-12-01','2026-12-01');
      INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,merge_commit_sha,check_kind,status,created_at,updated_at,verified_repository,verified_branch)
      SELECT 'org',project,gen_random_uuid(),item,'commit','specification',status,checked::timestamptz,checked::timestamptz,repo,'main'
      FROM (VALUES ('p1','a','passed','2026-12-20T15:00Z','primary'),('p1','a','failed','2026-12-21T15:00Z','primary'),
                   ('p1','a','failed','2026-12-22T15:00Z','primary'),('p1','b','passed','2026-12-22T16:00Z','primary'),
                   ('p1','a','passed','2026-12-22T18:00Z','secondary'),('p1','b','failed','2026-12-22T18:00Z',NULL),
                   ('p1','a','passed','2026-12-23T15:00Z','primary'),('p2','a','passed','2026-12-22T17:00Z','primary')) v(project,item,status,checked,repo);")
      .execute(&pool).await?;
    let health = read(&pool,None,None).await?.main_health.ok_or("expected main health")?;
    assert_eq!(health.red_since,Some(at("2026-12-21T15:00:00Z")));
    assert_eq!(health.paused_lanes,["alpha"]);
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let newer = report(&pool,None,"org","p1",None,(at("2026-12-24T20:00:00Z"),&zone)).await?;
    assert_eq!(newer.main_health.ok_or("expected main health")?.red_since,None);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn aging_checklist_precedes_second_cycle_and_excludes_started_items(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("goals.json");
    std::fs::write(&path,json!({"objectives":[{"id":"delivery","factory_project_id":"p1","domain":"incubation","title":"Delivery","since":"2026-11-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    sqlx::raw_sql("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
      SELECT gen_random_uuid(),'org','p1',item,'[\"intake\"]','[]','{}',jsonb_build_object('objectiveId','delivery','planType','planned'),'owner',created,created
      FROM (VALUES ('drop','2026-12-10T13:00Z'::timestamptz),('started','2026-12-01'),('new','2026-12-10T15:00Z'),('bound','2026-12-01')) v(item,created);
      INSERT INTO factory_run_bindings (org_id,factory_project_id,work_item_id,status,created_at) VALUES ('org','p1','bound','active','2026-12-15');")
        .execute(&pool).await?;
    start(&pool,"p1","existing","started","2026-12-16T15:00:00Z").await;
    let decisions = read(&pool,Some(&path),None).await?.decisions;
    assert_eq!(decisions.aged_items,["drop"]);
    Ok(())
}
