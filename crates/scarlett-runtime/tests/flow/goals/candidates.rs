use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn goal_review_closes_old_unstarted_planned_work_without_touching_other_projects(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::query("CREATE TABLE factory_run_bindings (org_id text, factory_project_id text, work_item_id text, status text)").execute(&pool).await?;
    for (id, project, age, stage) in [(1,"p1",15,"intake"),(2,"p1",5,"intake"),(3,"p1",15,"execute"),(4,"p2",15,"intake")] {
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at) VALUES ($1::uuid,'org',$2,gen_random_uuid()::text,jsonb_build_array($3::text),$4,'{}',$5,'owner',now()-make_interval(days=>$6),now(),now())")
            .bind(format!("12345678-0000-4000-8000-{id:012}")).bind(project).bind(stage)
            .bind(json!([{"stage":stage,"enteredAt":"2026-01-01T00:00:00Z"}]))
            .bind(json!({"objectiveId":"delivery","flowItem":"feature","planType":"planned"})).bind(age).execute(&pool).await?;
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("goals.json");
    std::fs::write(&path,json!({"objectives":[{"id":"delivery","factory_project_id":"p1","title":"Delivery","domain":"incubation","since":"2026-01-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    report(&pool, &path, "org", "p1").await?;
    let plan: String = sqlx::query_scalar("SELECT metadata->>'planType' FROM factory_board_items WHERE id='12345678-0000-4000-8000-000000000001'::uuid").fetch_one(&pool).await?;
    assert_eq!(plan, "planned");
    assert_eq!(scarlett_runtime::goals::sweep_aged(&pool, &path, "org", "p1").await?, 1);
    let rows: Vec<(String,String)> = sqlx::query_as("SELECT metadata->>'planType',stages->>0 FROM factory_board_items ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(rows, vec![("aged".into(),"canceled".into()),("planned".into(),"intake".into()),("planned".into(),"execute".into()),("planned".into(),"intake".into())]);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn goal_recommends_only_its_unstarted_cards_in_the_domain_mix(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("CREATE TABLE factory_work_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, title text);
        INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind)
        VALUES (gen_random_uuid(),'org','p1','work','intake',0,'Intake','resting');")
        .execute(&pool).await?;
    for (id, title, kind, plan, goal, stage) in [
        (1, "Foreign objective", "feature", "planned", "foreign", "intake"),
        (2, "Active", "feature", "planned", "delivery", "execute"),
        (3, "Already started", "feature", "planned", "delivery", "intake"),
        (4, "Product change", "feature", "planned", "delivery", "intake"),
        (5, "Known bug", "defect", "planned", "delivery", "intake"),
        (6, "More features", "feature", "unplanned", "delivery", "intake"),
        (7, "Maintenance", "debt", "unplanned", "delivery", "intake"),
        (8, "Improve flow", "improvement", "planned", "delivery", "intake"),
        (9, "Missing hypothesis", "feature", "planned", "delivery", "intake"),
        (10, "Wrong criterion", "feature", "planned", "delivery", "intake"),
    ] {
        let id = format!("12345678-0000-4000-8000-{id:012}");
        sqlx::query("WITH added AS (
            INSERT INTO factory_work_items VALUES (gen_random_uuid(),'org','p1',$2)
            RETURNING id
        ) INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,
            stage_history,sessions,metadata,created_by,created_at,updated_at)
        SELECT $1::uuid,'org','p1',id::text,'work',jsonb_build_array($3::text),'[]','{}',$4,'owner',
               now(),now() FROM added")
            .bind(id).bind(title).bind(stage)
            .bind(json!({"objectiveId": goal, "flowItem": kind, "planType": plan,
                "hypothesis": if title == "Missing hypothesis" { "  " } else { "Improve success by five points" },
                "keyResultId": if title == "Wrong criterion" { "unrelated" } else { "success" }, "expectedDelta":5}))
            .execute(&pool).await?;
    }
    start(&pool, "earlier", "12345678-0000-4000-8000-000000000003", T).await;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("goals.json");
    let mut body = json!({"objectives":[{
        "id":"delivery", "factory_project_id":"p1", "title":"Delivery", "domain":"platform",
        "since": "2026-12-01T00:00:00Z", "planning_capacity":2,
        "planning_inputs":{"strategy":"Reduce waiting","budget":{
            "agent_micro_usd":100,"hosting_micro_usd":200,"inference_micro_usd":300
        }},
        "key_results":[{"id":"success","metric":"run_success","target_percent":90}]
    }]});
    for (domain, titles) in [
        ("platform", ["Maintenance", "Improve flow"]),
        ("incubation", ["Product change", "Improve flow"]),
    ] {
        body["objectives"][0]["domain"] = json!(domain);
        std::fs::write(&path, body.to_string())?;
        let wire = serde_json::to_value(report(&pool, &path, "org", "p1").await?)?;
        assert_eq!(wire["goals"][0]["candidatePlan"]["inputs"], body["objectives"][0]["planning_inputs"]);
        assert_eq!(wire["goals"][0]["candidatePlan"]["reservedImprovement"], 1);
        let plan = wire["goals"][0]["candidatePlan"]["candidates"].as_array().ok_or("expected JSON array")?;
        assert_eq!(plan.iter().map(|c| c["title"].as_str().ok_or("expected candidate title")).collect::<Result<Vec<_>, _>>()?, titles);
        body["objectives"][0]["planning_capacity"] = json!(10);
        std::fs::write(&path, body.to_string())?;
        let expanded = serde_json::to_value(report(&pool, &path, "org", "p1").await?)?;
        assert_eq!(expanded["goals"][0]["candidatePlan"]["candidates"].as_array().ok_or("expected JSON array")?.len(), 5);
        body["objectives"][0]["planning_capacity"] = json!(2);
    }
    for capacity in [0, 101] {
        body["objectives"][0]["planning_capacity"] = json!(capacity);
        std::fs::write(&path, body.to_string())?;
        assert!(matches!(report(&pool, &path, "org", "p1").await,
            Err(GoalReadError::Goals(scarlett_core::goals::GoalsError::InvalidPlanningCapacity(_)))));
    }
    Ok(())
}
