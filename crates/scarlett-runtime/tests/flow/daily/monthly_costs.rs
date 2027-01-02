use super::{PgPool, at, day, report, schema};
use chrono::Utc;

const PROJECT: &str = "00000000-0000-4000-8000-000000000091";

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn month_end_budget_uses_historical_limit_and_scoped_actuals(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("INSERT INTO factory_cost_budgets
      (id,org_id,project_id,owner_id,tier,unit,period,limit_amount,created_at)
      VALUES ('00000000-0000-4000-8000-000000000001','org','00000000-0000-4000-8000-000000000091',
              'owner','cheap','microUsd','monthly',900,'2026-11-01'),
             ('00000000-0000-4000-8000-000000000002','org','00000000-0000-4000-8000-000000000091',
              'owner','mid','calls','monthly',40,'2026-11-01');
      INSERT INTO factory_cost_budget_history
      SELECT id,org_id,project_id,r.revision,r.amount,r.at FROM factory_cost_budgets
      CROSS JOIN (VALUES (1,500,'2026-11-25T00:00Z'::timestamptz),(2,900,'2027-01-01T00:00Z')) r(revision,amount,at)
      WHERE tier='cheap';
      INSERT INTO factory_agent_calls
      (id,call_id,budget_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,state,actual,actual_at,settled_at)
      SELECT gen_random_uuid(),gen_random_uuid(),b.id,'org',b.project_id,'a','r','work',b.tier,'p','m',c.requested,c.state,c.actual,c.settled,c.settled
      FROM factory_cost_budgets b JOIN (VALUES
        ('cheap','2026-12-01T00:00Z'::timestamptz,'settled',375,'2026-12-02T00:00Z'::timestamptz),
        ('cheap','2027-01-01T00:00Z','settled',700,'2027-01-01T01:00Z'),
        ('mid','2026-12-30T00:00Z','reserved',NULL,NULL)
      ) c(tier,requested,state,actual,settled) ON c.tier=b.tier;")
        .execute(&pool).await?;
    let report = report(&pool, None, "org", PROJECT, Some(day("2027-01-02")),
                        (at("2027-01-03T09:00:00Z"), &Utc)).await?;
    let cheap = report.monthly_budgets.iter().find(|row| row.tier == "cheap").ok_or("missing tier row")?;
    let mid = report.monthly_budgets.iter().find(|row| row.tier == "mid").ok_or("missing tier row")?;
    assert_eq!((cheap.plan, cheap.actual), (Some(500), Some(375)));
    assert_eq!((mid.plan, mid.actual), (None, None));
    Ok(())
}

async fn integration(pool: &PgPool, id: &str, run: &str, commit: &str, when: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO factory_trial_accepted_integrations
      (org_id,trial_id,project_id,work_item_id,run_id,commit_sha,effect_id,cost_pending_start_id,integrated_at)
      VALUES ('org',$1,$2,$3,$3,$4,$3,concat('00000000-0000-4000-8000-00000000000',$3)::uuid,$5)")
        .bind(id).bind(PROJECT).bind(run).bind(commit).bind(at(when))
        .execute(pool).await?;
    Ok(())
}

async fn outcome_evidence(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("INSERT INTO factory_trial_manifests VALUES
      ('org','trial-a','2026-10-02','2026-12-27','2026-10-01','{}'),
      ('org','trial-b','2026-10-02','2026-12-27','2026-10-01','{}');
      INSERT INTO factory_trial_acceptances SELECT org_id,trial_id,'2027-01-01','{}' FROM factory_trial_manifests;
      INSERT INTO factory_accepted_goal_runs (org_id,project_id,objective_id,key_result_id,run_id,assessor,accepted_at)
      SELECT 'org','00000000-0000-4000-8000-000000000091','delivery',kr,run,'owner','2027-01-01'
      FROM (VALUES ('1','latency'),('2','latency'),('3','latency'),('4','latency'),('2','quality'),('3','accuracy')) rows(run,kr);
      INSERT INTO factory_goal_outcome_samples
          (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value,sampled_at,baseline_commit_id,expected_delta)
      SELECT 'org','00000000-0000-4000-8000-000000000091','delivery',kr,run,commit_id,value,'2027-01-01',base,-5
      FROM (VALUES ('1','latency','parent',20,NULL),('1','latency','november',15,'parent'),
                   ('2','latency','parent',20,NULL),('2','latency','december',15,'parent'),
                   ('4','latency','parent',20,NULL),('4','latency','second-december',15,'parent'),
                   ('3','accuracy','parent',20,NULL),('3','accuracy','missing-cost',15,'parent')) samples(run,kr,commit_id,value,base);
      INSERT INTO factory_work_item_funding_reservations
      (pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,granted_microusd,remaining_microusd)
      SELECT concat('00000000-0000-4000-8000-00000000000',run)::uuid,'org','00000000-0000-4000-8000-000000000091',run,1,1,'owner',1,50000000,0
      FROM (VALUES ('1'),('2'),('4')) runs(run);
      INSERT INTO factory_work_item_funding_tickets
      (ticket_id,pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,call_number,provider,model,scope,reserved_microusd,actual_microusd,status,updated_at)
      SELECT gen_random_uuid(),r.pending_start_id,r.org_id,r.factory_project_id,r.work_item_id,1,1,'owner',1,1,'p','m','work',50000000,c.paid,'settled','2027-01-01'
      FROM factory_work_item_funding_reservations r JOIN (VALUES ('1',10000000),('2',25000000),('4',5000000)) c(run,paid) ON c.run=r.work_item_id;")
        .execute(pool).await?;
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn monthly_cost_per_point_uses_trusted_unique_integrations_and_complete_evidence(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    outcome_evidence(&pool).await?;
    integration(&pool, "trial-a", "1", "november", "2026-11-25T10:00:00Z").await?;
    integration(&pool, "trial-a", "2", "december", "2026-12-20T10:00:00Z").await?;
    integration(&pool, "trial-b", "2", "december", "2026-12-20T10:00:00Z").await?;
    integration(&pool, "trial-a", "4", "second-december", "2026-12-21T10:00:00Z").await?;
    integration(&pool, "trial-b", "3", "missing-cost", "2026-12-22T10:00:00Z").await?;
    sqlx::query("DELETE FROM factory_accepted_goal_runs WHERE key_result_id='latency' AND run_id='3'")
        .execute(&pool).await?;
    let read = || report(&pool, None, "org", PROJECT, Some(day("2027-01-02")),
                         (at("2027-01-03T09:00:00Z"), &Utc));
    let report = read().await?;
    let ratio = |key| report.monthly_outcome_costs.iter()
        .find(|row| row.key_result_id == key)
        .map(|row| row.usd_per_point)
        .ok_or_else(|| format!("missing monthly outcome cost for {key}"));
    assert_eq!((ratio("latency")?.previous, ratio("latency")?.value), (Some(2.0), Some(3.0)));
    assert_eq!(ratio("accuracy")?.value, None);
    assert_eq!(ratio("quality")?.value, None);
    sqlx::query("INSERT INTO factory_accepted_goal_runs (org_id,project_id,objective_id,key_result_id,run_id,assessor,accepted_at) VALUES ('org',$1,'delivery','latency','3','owner','2027-01-01')")
        .bind(PROJECT).execute(&pool).await?;
    let updated = read().await?;
    let latency = updated.monthly_outcome_costs.iter().find(|row| row.key_result_id == "latency").ok_or("missing key_result_id row")?;
    assert_eq!((latency.usd_per_point.previous, latency.usd_per_point.value), (Some(2.0), None));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn measured_landings_net_regressions_and_withhold_incomplete_costs(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    for (item, delta, usd) in [("improvement",-6.0,8.0),("regression",2.0,4.0)] {
        sqlx::query("WITH landing AS (
            INSERT INTO factory_work_item_landings(org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,cost_usd,costs_complete,landed_at)
            VALUES ('org',$1,$2,gen_random_uuid(),$2,1,$3::float8,true,'2026-12-20') RETURNING *
        ) INSERT INTO scarlett_post_merge_checks(org_id,project_id,work_item_id,run_id,merge_commit_sha,objective_id,key_result_id,
            check_kind,status,expected_delta,outcome_change,settled_at,result)
            SELECT org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,'delivery','latency','benchmark','passed',-5,$4,
                '2026-12-21',jsonb_build_object('comparisonRecorded',true) FROM landing")
            .bind(PROJECT).bind(item).bind(usd).bind(delta).execute(&pool).await?;
    }
    let read = || report(&pool, None, "org", PROJECT, Some(day("2027-01-02")), (at("2027-01-03T09:00:00Z"), &Utc));
    let measured = read().await?;
    let row = measured.monthly_outcome_costs.iter().find(|row| row.key_result_id=="latency").ok_or("missing latency")?;
    assert_eq!(row.usd_per_point.value,Some(3.0));
    sqlx::query("UPDATE factory_work_item_landings SET costs_complete=false WHERE org_id='org' AND factory_project_id=$1 AND work_item_id='regression'")
        .bind(PROJECT).execute(&pool).await?;
    let incomplete = read().await?;
    let row = incomplete.monthly_outcome_costs.iter().find(|row| row.key_result_id=="latency").ok_or("missing incomplete latency")?;
    assert_eq!(row.usd_per_point.value,None);
    Ok(())
}
