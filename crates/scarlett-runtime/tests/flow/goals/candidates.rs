use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn goal_recommends_only_its_unstarted_cards_in_the_domain_mix(pool: PgPool) {
    schema(&pool).await;
    sqlx::raw_sql("CREATE TABLE factory_work_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, title text);
        INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind)
        VALUES (gen_random_uuid(),'org','p1','work','intake',0,'Intake','resting');")
        .execute(&pool).await.unwrap();
    for (id, title, kind, plan, goal, stage) in [
        (1, "Foreign objective", "feature", "planned", "foreign", "intake"),
        (2, "Active", "feature", "planned", "delivery", "execute"),
        (3, "Already started", "feature", "planned", "delivery", "intake"),
        (4, "Product change", "feature", "planned", "delivery", "intake"),
        (5, "Known bug", "defect", "planned", "delivery", "intake"),
        (6, "More features", "feature", "unplanned", "delivery", "intake"),
        (7, "Maintenance", "debt", "unplanned", "delivery", "intake"),
        (8, "Improve flow", "improvement", "planned", "delivery", "intake"),
    ] {
        let id = format!("12345678-0000-4000-8000-{id:012}");
        sqlx::query("WITH added AS (
            INSERT INTO factory_work_items VALUES (gen_random_uuid(),'org','p1',$2)
            RETURNING id
        ) INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,
            stage_history,sessions,metadata,created_by,created_at,updated_at)
        SELECT $1::uuid,'org','p1',id::text,'work',jsonb_build_array($3::text),'[]','{}',$4,'owner',
               '2026-12-10'::timestamptz,'2026-12-10'::timestamptz FROM added")
            .bind(id).bind(title).bind(stage)
            .bind(json!({"objectiveId": goal, "flowItem": kind, "planType": plan}))
            .execute(&pool).await.unwrap();
    }
    start(&pool, "earlier", "12345678-0000-4000-8000-000000000003", T).await;
    let dir = tempfile::tempdir().unwrap();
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
        std::fs::write(&path, body.to_string()).unwrap();
        let wire = serde_json::to_value(report(&pool, &path, "org", "p1").await.unwrap()).unwrap();
        assert_eq!(wire["goals"][0]["candidatePlan"]["inputs"], body["objectives"][0]["planning_inputs"]);
        assert_eq!(wire["goals"][0]["candidatePlan"]["reservedImprovement"], 1);
        let plan = wire["goals"][0]["candidatePlan"]["candidates"].as_array().unwrap();
        assert_eq!(plan.iter().map(|c| c["title"].as_str().unwrap()).collect::<Vec<_>>(), titles);
    }
    for capacity in [0, 101] {
        body["objectives"][0]["planning_capacity"] = json!(capacity);
        std::fs::write(&path, body.to_string()).unwrap();
        assert!(matches!(report(&pool, &path, "org", "p1").await,
            Err(GoalReadError::Goals(scarlett_core::goals::GoalsError::InvalidPlanningCapacity(_)))));
    }
}
