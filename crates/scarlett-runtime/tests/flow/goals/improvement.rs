use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn project_goals_report_strategy_and_budget_without_cross_project_leaks(pool: PgPool) {
    schema(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goals.json");
    let body = json!({"objectives":[{
        "id":"delivery", "factory_project_id":"p1", "title":"Improve delivery", "domain":"core",
        "since":DateTime::from_timestamp_millis(T).unwrap(),
        "planning_inputs":{"strategy":"Reduce waiting", "budget":{
            "agent_micro_usd":100, "hosting_micro_usd":200, "inference_micro_usd":300
        }},
        "key_results":[{"id":"yield", "metric":"run_success", "target_percent":90}]
    }]});
    std::fs::write(&path, body.to_string()).unwrap();
    let visible = serde_json::to_value(report(&pool, &path, "org", "p1").await.unwrap()).unwrap();
    assert_eq!(visible["goals"][0]["planningInputs"]["strategy"], "Reduce waiting");
    assert_eq!(visible["goals"][0]["planningInputs"]["budget"], json!({
        "agent_micro_usd":100, "hosting_micro_usd":200, "inference_micro_usd":300
    }));
    let other = report(&pool, &path, "org", "p2").await.unwrap();
    assert!(other.goals.is_empty());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn a_met_loop_target_does_not_hide_a_counterweight_regression(pool: PgPool) {
    schema(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goals.json");
    let body = json!({"objectives":[{
        "id":"delivery", "factory_project_id":"p1", "title":"Reduce toil", "domain":"core",
        "since":DateTime::from_timestamp_millis(T).unwrap(),
        "improvement":{"loop_metric":"run_success","counterweight":"cards_published_unaided","baseline_percent":50},
        "key_results":[
            {"id":"yield","metric":"run_success","target_percent":90},
            {"id":"independence","metric":"cards_published_unaided","target_percent":60}
        ]
    }]});
    std::fs::write(&path, body.to_string()).unwrap();
    let snapshot = || async {
        serde_json::to_value(report(&pool, &path, "org", "p1").await.unwrap()).unwrap()
    };
    assert_eq!(snapshot().await["goals"][0]["improvement"]["nonRegression"], "unmeasured");
    for id in ["12345678-0000-4000-8000-000000000001", "12345678-0000-4000-8000-000000000002"] {
        sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, stages, stage_history, sessions, metadata, created_by, created_at, updated_at) VALUES ($1::text::uuid, 'org', 'p1', $1::text, '[]', '[]', '{}', '{\"objectiveId\":\"delivery\"}', 'owner', now(), now())")
            .bind(id).execute(&pool).await.unwrap();
    }
    start(&pool, "foreign", "unlinked", T).await;
    end(&pool, "foreign", "unlinked", T + 1, "failed").await;
    start(&pool, "first", "12345678-0000-4000-8000-000000000001", T).await;
    end(&pool, "first", "12345678-0000-4000-8000-000000000001", T + 2, "complete").await;
    let measured = snapshot().await;
    assert_eq!(measured["goals"][0]["keyResults"][0]["currentPercent"], 100.0);
    assert_eq!(measured["goals"][0]["keyResults"][0].get("controllerAction"), None);
    assert_eq!(measured["goals"][0]["keyResults"][1]["controllerAction"], "reconsider_outcome");
    assert_eq!(measured["goals"][0]["improvement"]["nonRegression"], "regressed");
    start(&pool, "second", "12345678-0000-4000-8000-000000000002", T + 3).await;
    publish(&pool, "second", "12345678-0000-4000-8000-000000000002", T + 4).await;
    end(&pool, "second", "12345678-0000-4000-8000-000000000002", T + 5, "complete").await;
    assert_eq!(snapshot().await["goals"][0]["improvement"]["nonRegression"], "maintained");
}
