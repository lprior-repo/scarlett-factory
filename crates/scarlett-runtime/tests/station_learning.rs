use chrono::{DateTime, Utc};
use scarlett_runtime::{daily::{improvement_work::create_for_month,monthly_learning::refit},goals::hypothesis_work::sweep,pg::difficulty_routing::{Difficulty,work_item_difficulty}};
use serde_json::{Value,json};
use sqlx::PgPool;

async fn setup(pool:&PgPool) -> Result<(),sqlx::Error> {
    for sql in [include_str!("flow/fixtures/schema.sql"),include_str!("../src/events/schema.sql"),
        include_str!("../../../migrations/whole-schema-work-items.sql"),include_str!("../../../migrations/0522-goal-outcome-samples.sql"),
        include_str!("../../../migrations/0535-outcome-sample-attribution.sql"),include_str!("../../../migrations/0540-post-merge-checks.sql"),
        include_str!("../../../migrations/0547-work-item-landings.sql"),include_str!("../../../migrations/0563-learning-stations.sql"),
        include_str!("../../../migrations/0630-routing-proposals.sql"),include_str!("../../../migrations/0631-routing-decisions.sql"),
        include_str!("../../../migrations/0555-goal-budget-states.sql"),include_str!("../../../migrations/0583-station-skill-evidence.sql"),
        "INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind) VALUES (gen_random_uuid(),'org','p','work','backlog',0,'Backlog','resting')"] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn competing_goal_sweeps_file_one_actionable_hypothesis_per_failure(pool:PgPool) -> Result<(),Box<dyn std::error::Error>> {
    setup(&pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,attempt,outcome) VALUES ('red','run_end',now(),'org','p','source','r1','work',1,'error')").execute(&pool).await?;
    let temp=tempfile::tempdir()?;
    let goals=temp.path().join("goals.json");
    std::fs::write(&goals,json!({"objectives":[{"id":"quality","factory_project_id":"p","domain":"core","title":"Quality","since":"2000-01-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    tokio::try_join!(sweep(&pool,&goals,"org","p"),sweep(&pool,&goals,"org","p"))?;
    let (tags,title):(Value,String)=sqlx::query_as("SELECT b.metadata,w.title FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id").fetch_one(&pool).await?;
    assert_eq!(tags["flowItem"],"improvement"); assert_eq!(tags["startTier"],"smart");
    assert_eq!(tags["objectiveId"],"quality"); assert_eq!(tags["keyResultId"],"success"); assert_eq!(tags["expectedDelta"].as_f64(),Some(90.0));
    assert!(title.contains("success"));
    tokio::try_join!(sweep(&pool,&goals,"org","p"),sweep(&pool,&goals,"org","p"))?;
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM factory_work_items").fetch_one(&pool).await?;
    assert_eq!(count,1);
    assert_eq!(tags["hypothesisPlanning"],"planner_not_configured");
    sqlx::query("DELETE FROM scarlett.event WHERE idem_key='red'").execute(&pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,attempt,outcome) VALUES ('red-again','run_end',now(),'org','p','source','r2','work',1,'error')").execute(&pool).await?;
    tokio::try_join!(sweep(&pool,&goals,"org","p"),sweep(&pool,&goals,"org","p"))?;
    let observations: Vec<String> = sqlx::query_scalar("SELECT metadata->>'goalResultKey' FROM factory_board_items WHERE metadata->>'hypothesisPlanning'='planner_not_configured' AND metadata->>'expectedDelta'='90.0'").fetch_all(&pool).await?;
    let [first, second] = observations.as_slice() else { return Err("expected two distinct observations".into()); };
    assert_ne!(first, second);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn refused_smart_plan_keeps_the_one_generic_hypothesis(pool: PgPool) -> Result<(),Box<dyn std::error::Error>> {
    use scarlett_runtime::goals::hypothesis_work::sweep_with_planner;
    setup(&pool).await?;
    let project = uuid::Uuid::new_v4();
    let id = project.to_string();
    sqlx::query("INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind) VALUES (gen_random_uuid(),'org',$1,'work','backlog',0,'Backlog','resting')")
        .bind(&id).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_goal_budget_states (org_id,project_id,goal_id,status,approval_id,blocked_work_item_id) VALUES ('org',$1,'quality','needs_owner',gen_random_uuid(),'held')")
        .bind(project).execute(&pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,attempt,outcome) VALUES ('paused','run_end',now(),'org',$1,'source','r1','work',1,'error')")
        .bind(&id).execute(&pool).await?;
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("goals.json");
    std::fs::write(&path,json!({"objectives":[{"id":"quality","factory_project_id":id,"domain":"core","title":"Quality","since":"2000-01-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    let sweep_once = || sweep_with_planner(&pool,&path,"org",&id,Some("topapi/gpt-6.2-sol"));
    tokio::try_join!(sweep_once(),sweep_once())?;
    let cards: Vec<(String,String,String)> = sqlx::query_as("SELECT b.metadata->>'hypothesisPlanning',b.metadata->>'hypothesis',w.description FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id WHERE b.factory_project_id=$1")
        .bind(&id).fetch_all(&pool).await?;
    let [(status, hypothesis, description)] = cards.as_slice() else { return Err("one fallback was required".into()) };
    assert_eq!(status,"planner_budget_refused");
    assert_eq!(hypothesis,description);
    assert!(hypothesis.contains("90.00%"));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn station_edits_require_improved_replay_and_retries_keep_their_original_version(pool: PgPool) -> Result<(),Box<dyn std::error::Error>> {
    use scarlett_runtime::pg::station_skills::{enable_replayed,pin_attempt,pin_kickoff,replay_next};
    setup(&pool).await?;
    let pin = |key, text: &str| pin_kickoff(&pool,"org","p",key,"factory-build",text.to_owned());
    assert_eq!(pin("first", "baseline").await?, "baseline");
    let mut tx = pool.begin().await?;
    for run in ["one","two"] {
        pin_attempt(&mut tx,"org","p","first",run,Some("baseline\n\nARGUMENTS: repair the parser")).await?;
        sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,attempt,outcome,failure_class) VALUES ($1,'run_end',now(),'org','p','item',$1,'work',1,'error','missing_context')")
            .bind(run).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    assert_eq!(pin("second","revised").await?,"baseline");
    let digest: String = sqlx::query_scalar("SELECT requested_digest FROM factory_station_skill_active").fetch_one(&pool).await?;
    assert!(!enable_replayed(&pool,"org","p","factory-build",&digest).await?);
    assert!(matches!(replay_next(&pool,"org","p","unconfigured").await,Err(scarlett_runtime::pg::station_skills::Error::InvalidEvaluator)));
    for run in ["one","two"] {
        sqlx::query("INSERT INTO factory_station_skill_replays (org_id,project_id,skill,baseline_digest,candidate_digest,run_id,before_passed,after_passed)
            SELECT org_id,project_id,skill,digest,$2,run_id,false,true FROM factory_station_skill_attempts WHERE run_id=$1")
            .bind(run).bind(&digest).execute(&pool).await?;
        assert_eq!(enable_replayed(&pool,"org","p","factory-build",&digest).await?,run=="two");
    }
    assert_eq!(pin("fresh","revised").await?,"revised");
    assert_eq!(pin("first","revised").await?,"baseline");
    let mut tx = pool.begin().await?;
    pin_attempt(&mut tx,"org","p","fresh","three",Some("revised")).await?;
    tx.commit().await?;
    let versions: Vec<(i32,String)> = sqlx::query_as("SELECT version,digest FROM factory_station_skill_attempts ORDER BY CASE run_id WHEN 'one' THEN 1 WHEN 'two' THEN 2 ELSE 3 END").fetch_all(&pool).await?;
    let [before,retry,after] = versions.as_slice() else { return Err("expected three pinned attempts".into()) };
    assert_eq!(before,retry);
    assert!(before.0<after.0);
    assert_ne!(before.1,after.1);
    assert_eq!(after.1,digest);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn refuted_delivery_files_one_linked_smart_diagnosis(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    setup(&pool).await?;
    let source: String = sqlx::query_scalar("INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
        VALUES (gen_random_uuid(),'org','p','Original work',now(),now()) RETURNING id::text")
        .fetch_one(&pool).await?;
    sqlx::query("INSERT INTO factory_goal_outcome_samples
        (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value,baseline_commit_id,expected_delta,budget_met)
        VALUES ('org','p','quality','success',$1,'parent',80,NULL,NULL,NULL),
        ('org','p','quality','success',$1,'regression',75,'parent',5,true),
        ('org','p','quality','success',$1,'improvement',86,'parent',5,true),
        ('foreign','p','quality','success',$1,'parent',80,NULL,NULL,NULL),
        ('foreign','p','quality','success',$1,'foreign-regression',70,'parent',5,true)")
        .bind(&source).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org','p',$1,'[]','[]','{}','{\"objectiveId\":\"quality\",\"keyResultId\":\"success\",\"hypothesis\":\"Improve quality\"}','user',now(),now())").bind(&source).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,costs_complete,landed_at) VALUES ('org','p',$1,gen_random_uuid(),'regression',1,false,now())").bind(&source).execute(&pool).await?;
    let temp = tempfile::tempdir()?;
    let goals = temp.path().join("goals.json");
    std::fs::write(&goals, json!({"objectives":[{"id":"quality","factory_project_id":"p","domain":"core",
        "title":"Quality","since":"2000-01-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    tokio::try_join!(sweep(&pool, &goals, "org", "p"), sweep(&pool, &goals, "org", "p"))?;
    sweep(&pool, &goals, "org", "p").await?;
    let rows: Vec<(String, String, String, Value)> = sqlx::query_as("SELECT w.id::text,w.title,b.stages->>0,b.metadata
        FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
        AND w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id WHERE b.metadata ? 'diagnosedWorkItem'")
        .fetch_all(&pool).await?;
    let [(id, title, stage, tags)] = rows.as_slice() else { return Err("expected exactly one diagnosis card".into()); };
    assert_ne!(id, &source);
    assert_eq!(title, "Diagnose refuted bet for success");
    assert_eq!(stage, "backlog");
    assert_eq!(tags["diagnosedWorkItem"], source);
    assert_eq!(tags["objectiveId"], "quality");
    assert_eq!(tags["keyResultId"], "success");
    assert_eq!(tags["startTier"], "smart");
    assert_eq!(tags["flowItem"], "improvement");
    assert_eq!(tags["planType"], "planned");
    let diagnosis = tags["hypothesis"].as_str().ok_or("missing diagnosis question")?;
    assert!(diagnosis.contains("regression") && diagnosis.contains("code, contract, or hypothesis"));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn concurrent_monthly_review_files_only_the_dominant_recorded_cause(pool:PgPool) -> Result<(),Box<dyn std::error::Error>> {
    setup(&pool).await?;
    let to=Utc::now(); let from=to-chrono::Duration::days(30);
    sqlx::query("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,merge_commit_sha,check_kind,status,updated_at) SELECT 'org',project,gen_random_uuid(),'revision',kind,status,$1 FROM (VALUES ('p','benchmark','failed'),('p','benchmark','failed'),('p','specification','failed'),('p','specification','passed'),('other','mutation','failed')) x(project,kind,status)")
        .bind(from+chrono::Duration::days(1)).execute(&pool).await?;
    let (a,b)=tokio::try_join!(create_for_month(&pool,"org","p",from,to),create_for_month(&pool,"org","p",from,to))?;
    assert_eq!(a+b,1);
    let tags:Value=sqlx::query_scalar("SELECT metadata FROM factory_board_items").fetch_one(&pool).await?;
    assert_eq!(tags["station"],"outcome"); assert_eq!(tags["failureClass"],"benchmark"); assert_eq!(tags["failureCount"],2);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn landed_cost_per_outcome_changes_only_the_matching_live_route(pool:PgPool) -> Result<(),Box<dyn std::error::Error>> {
    setup(&pool).await?;
    let to:DateTime<Utc>=sqlx::query_scalar("SELECT date_trunc('month',now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'").fetch_one(&pool).await?;
    let from=to-chrono::Duration::days(20);
    sqlx::raw_sql("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) SELECT gen_random_uuid(),'org','p',area,'[]','[]','{}',jsonb_build_object('difficulty','moderate','flowItem','feature','repoArea',area),'user',now(),now() FROM (VALUES ('compiler'),('web')) a(area);").execute(&pool).await?;
    install_landing(&pool,from,"cheap",2.0,1.0).await?;
    install_landing(&pool,from,"mid",6.0,10.0).await?;
    install_landing(&pool,from,"smart",1.0,100.0).await?;
    assert_eq!(refit(&pool,"org","p",from,to).await?,1);
    assert_eq!(refit(&pool,"org","p",from,to).await?,0);
    assert_eq!(work_item_difficulty(&pool,"org","p","compiler").await?,Some(Difficulty::Moderate));
    let (winner, evidence): (String, Value) = sqlx::query_as("UPDATE factory_monthly_routing SET decision='accepted',decided_by='owner',decided_at=now() WHERE org_id='org' AND project_id='p' AND decision='pending' RETURNING starting_tier,comparisons").fetch_one(&pool).await?;
    assert_eq!(winner,"mid");
    assert_eq!(evidence[1]["outcomeCost"].as_f64(),Some(0.6));
    assert_eq!(work_item_difficulty(&pool,"org","p","compiler").await?,Some(Difficulty::Learned(scarlett_types::Tier::Mid)));
    assert_eq!(work_item_difficulty(&pool,"org","p","web").await?,Some(Difficulty::Moderate));
    Ok(())
}

async fn install_landing(pool:&PgPool,at:DateTime<Utc>,tier:&str,cost:f64,movement:f64) -> Result<(),sqlx::Error> {
    let run=uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,cost_usd,costs_complete,landed_at,difficulty,task_type,repo_area,starting_tier) VALUES ('org','p',$1,$2,$1,1,$3::float8::numeric,true,$4,'moderate','feature','compiler',$1)")
        .bind(tier).bind(run).bind(cost).bind(at).execute(pool).await?;
    sqlx::query("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,merge_commit_sha,check_kind,status,result) VALUES ('org','p',$1,$2,$2,'benchmark','passed',jsonb_build_object('comparisonRecorded',true))")
        .bind(run).bind(tier).execute(pool).await?;
    sqlx::query("INSERT INTO factory_goal_outcome_samples (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value,baseline_commit_id,expected_delta,budget_met) VALUES ('org','p','quality','speed',$1,'parent',0,NULL,NULL,NULL),('org','p','quality','speed',$1,$1,$2,'parent',1,true)")
        .bind(tier).bind(movement).execute(pool).await?;
    Ok(())
}
