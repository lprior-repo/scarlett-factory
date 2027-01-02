use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn debt_delivery_cycles_are_compared_with_later_feature_throughput(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","title":"Delivery","domain":"incubation","since":"2026-10-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    for (project, kind, time) in [
        ("p1", "feature", "2026-11-27T15:00:00Z"),
        ("p1", "debt", "2026-12-03T15:00:00Z"),
        ("p1", "debt", "2026-12-10T15:00:00Z"),
        ("p1", "feature", "2026-12-18T15:00:00Z"),
        ("p1", "feature", "2026-12-19T15:00:00Z"),
        ("p2", "feature", "2026-12-18T15:00:00Z"),
    ] {
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org',$1,gen_random_uuid()::text,'[]',$2,'{}',$3,'local',$4,$4)")
            .bind(project).bind(json!([{"stage":"done","enteredAt":time}])).bind(json!({"objectiveId":"delivery","flowItem":kind})).bind(at(time)).execute(&pool).await?;
    }
    let value = read(&pool, Some(&path), None).await?;
    let review = &value.debt_capacity[0];
    assert_eq!(review.debt_cycles, [1, 1]);
    assert_eq!((review.earlier_features, review.later_features, review.capacity_increased), (1, 2, Some(true)));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn monthly_distribution_uses_calendar_months_and_goal_scope(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","title":"Delivery","domain":"core","since":"2026-01-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    for (project, goal, flow, plan, time) in [("p1","delivery","feature","planned","2026-12-05T15:00:00Z"),("p1","delivery","defect","unplanned","2026-12-15T15:00:00Z"),("p1","delivery","feature","unplanned","2026-11-15T15:00:00Z"),("p2","delivery","feature","planned","2026-12-16T15:00:00Z"),("p1","other","feature","planned","2026-12-16T15:00:00Z")] {
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org',$1,gen_random_uuid()::text,'[]',$2,'{}',$3,'owner',$4,$4)")
            .bind(project).bind(json!([{"stage":"done","enteredAt":time}])).bind(json!({"objectiveId":goal,"flowItem":flow,"planType":plan})).bind(at(time)).execute(&pool).await?;
    }
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, Some(&path), "org", "p1", None, (at("2027-01-02T20:00:00Z"), &zone)).await?;
    let mix = &value.monthly_distributions[0];
    assert_eq!(mix.from, at("2026-12-01T14:00:00Z"));
    assert_eq!(mix.flow_counts.get("feature"), Some(&1));
    assert_eq!(mix.flow_counts.get("defect"), Some(&1));
    assert_eq!(mix.plan_counts.get("planned"), Some(&1));
    assert_eq!(mix.previous_plan_counts.get("unplanned"), Some(&1));
    assert_eq!(mix.targets.feature_percent, 45);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_alert_flags_rising_features_followed_by_lane_defects(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    for (project, board, kind, time) in [
        ("p1", "alpha", "feature", "2026-12-19T15:00:00Z"),
        ("p1", "alpha", "feature", "2026-12-20T15:00:00Z"),
        ("p1", "alpha", "defect", "2026-12-21T15:00:00Z"),
        ("p1", "beta", "defect", "2026-12-21T15:00:00Z"),
        ("p2", "alpha", "defect", "2026-12-21T15:00:00Z"),
        ("p1", "alpha", "defect", "2026-12-23T15:00:00Z"),
    ] {
        let history = if kind == "feature" { json!([{"stage":"done","enteredAt":time}]) } else { json!([]) };
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org',$1,gen_random_uuid()::text,$2,'[]',$3,'{}',$4,'local',$5,$5)")
            .bind(project).bind(board).bind(history).bind(json!({"flowItem":kind})).bind(at(time)).execute(&pool).await?;
    }
    let value = read(&pool, None, None).await?;
    assert_eq!(value.lane_defect_alerts.len(), 1);
    let alert = &value.lane_defect_alerts[0];
    assert_eq!((&*alert.lane, alert.recent_features, alert.previous_features, alert.defects), ("alpha", 2, 0, 1));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_work_mix_counts_deliveries_for_the_objective_and_project(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","title":"Delivery","domain":"core","since":"2026-12-01T00:00:00Z","planning_targets":{"cycle":"weekly","plannedShareMinPercent":60,"plannedShareMaxPercent":80,"featurePercent":50,"defectPercent":25,"riskPercent":10,"debtPercent":15},"key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    for (project, objective, kind, when) in [
        ("p1", "delivery", "feature", "2026-12-20T15:00:00Z"),
        ("p1", "delivery", "defect", "2026-12-21T15:00:00Z"),
        ("p1", "other", "feature", "2026-12-20T15:00:00Z"),
        ("p2", "delivery", "feature", "2026-12-20T15:00:00Z"),
        ("p1", "delivery", "feature", "2026-12-24T15:00:00Z"),
    ] {
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org',$1,gen_random_uuid()::text,'[]',$2,'{}',$3,'local',$4,$4)")
            .bind(project).bind(json!([{"stage":"done","enteredAt":when}]))
            .bind(json!({"objectiveId":objective,"flowItem":kind})).bind(at(when)).execute(&pool).await?;
    }
    let value = read(&pool, Some(&path), None).await?;
    let mix = &value.work_mixes[0];
    assert_eq!(mix.targets.feature_percent, 50);
    assert_eq!(mix.targets.defect_percent, 25);
    assert_eq!(mix.counts.get("feature"), Some(&1));
    assert_eq!(mix.counts.get("defect"), Some(&1));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn routing_review_groups_runs_by_starting_tier_and_accepted_outcomes(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let project = "a7100000-0000-4000-8000-000000000001";
    sqlx::query("INSERT INTO factory_agent_calls (id,call_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,actual,state,actual_at,settled_at) SELECT id,id,'org',$1::text::uuid,'agent',run,'review',tier,'provider','model',requested_at,actual,'settled',requested_at,requested_at FROM (VALUES (gen_random_uuid(),'one','cheap','2026-12-22T15:00Z'::timestamptz,1000000),(gen_random_uuid(),'one','smart','2026-12-22T16:00Z'::timestamptz,2000000),(gen_random_uuid(),'two','cheap','2026-12-23T15:00Z'::timestamptz,1000000)) AS calls(id,run,tier,requested_at,actual)").bind(project).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_accepted_goal_runs (org_id,project_id,objective_id,key_result_id,run_id,assessor,accepted_at) VALUES ('org',$1,'goal','kr','one','owner','2026-12-24')").bind(project).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_routing_recommendations (id,org_id,project_id,owner_id,requested_by,role,from_provider,from_model,to_provider,to_model,reason,samples,escalation_rate,status,created_at) VALUES ('00000000-0000-4000-8000-000000000004','org',$1::text::uuid,'owner','owner','review','provider','a','provider','b','quality',2,0.5,'pending','2026-12-24')").bind(project).execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, None, "org", project, None, (at("2026-12-29T20:00:00Z"), &zone)).await?;
    let tier = &value.weekly_routing[0];
    assert_eq!((tier.starting_tier.as_str(), tier.runs, tier.escalated, tier.outcome_points), ("cheap", 2, 1, 1));
    assert_eq!(tier.escalation_percent, 50.0);
    assert_eq!(tier.cost_per_outcome_usd, Some(4.0));
    assert_eq!(value.routing_proposals[0].to_model, "b");
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn weekly_bet_scorecard_counts_latest_verdicts_with_project_scope(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","title":"Delivery","domain":"core","since":"2026-12-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    sqlx::query("INSERT INTO public.factory_goal_bet_verdicts (org_id,project_id,objective_id,objective_since,work_item_id,verdict,decided_by,decided_at) VALUES ('org','p1','delivery','2026-12-01','a','confirmed','owner','2026-12-22'),('org','p1','delivery','2026-12-01','a','refuted','owner','2026-12-23'),('org','p1','delivery','2026-12-01','b','refuted','owner','2026-12-24'),('org','p1','delivery','2026-12-01','c','confirmed','owner','2026-12-24'),('org','p2','delivery','2026-12-01','d','confirmed','owner','2026-12-24'),('org','p1','delivery','2026-12-01','e','confirmed','owner','2026-12-29')").execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, Some(&path), "org", "p1", None, (at("2026-12-29T20:00:00Z"), &zone)).await?;
    let item = &value.weekly_bet_scorecards[0];
    assert_eq!((item.confirmed, item.refuted, item.inconclusive), (1, 2, 0));
    assert_eq!(item.refuted_percent, Some(200.0 / 3.0));
    assert!(item.rethink_strategy);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn decision_trial_compares_equal_periods_for_the_same_project(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives": [{
        "id":"delivery", "factory_project_id":"p1", "title":"Delivery", "domain":"core",
        "since":"2026-12-01T00:00:00Z",
        "improvement":{"loop_metric":"run_success","counterweight":"cards_published_unaided","baseline_percent":50},
        "key_results":[{"id":"success","metric":"run_success","target_percent":90},{"id":"cards","metric":"cards_published_unaided","target_percent":60}]
    }]}).to_string())?;
    sqlx::query("INSERT INTO public.factory_improvement_decisions (org_id,project_id,objective_id,objective_since,decision,decided_by,decided_at,metric,baseline_from,baseline_percent) VALUES ('org','p1','delivery','2026-12-01','change','owner','2026-12-15','run_success','2026-12-08',50)").execute(&pool).await?;
    sqlx::query("INSERT INTO public.factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000001','org','p1','work','[]','[]','{}','{\"objectiveId\":\"delivery\"}','owner','2026-12-01','2026-12-01')").execute(&pool).await?;
    end(&pool, "trial", "2026-12-16T12:00:00Z", ("complete", None), None).await;
    end(&pool, "outside", "2026-12-23T12:00:00Z", ("error", None), None).await;
    sqlx::query("UPDATE scarlett.event SET work_item_id='00000000-0000-4000-8000-000000000001' WHERE run_id IN ('trial','outside')").execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, Some(&path), "org", "p1", Some(day("2026-12-23")), (at("2026-12-29T20:00:00Z"), &zone)).await?;
    let trial = value.weekly_improvements[0].trial.as_ref().ok_or("expected improvement trial")?;
    assert_eq!(trial.baseline_percent, Some(50.0));
    assert_eq!(trial.trial_percent, Some(100.0));
    assert_eq!(trial.improved, Some(true));
    let foreign = report(&pool, Some(&path), "other", "p1", Some(day("2026-12-23")), (at("2026-12-29T20:00:00Z"), &zone)).await?;
    assert!(foreign.weekly_improvements[0].trial.is_none());
    Ok(())
}
#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn weekly_improvement_reports_metrics_and_scoped_decision(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives": [{
        "id":"delivery", "factory_project_id":"p1", "title":"Improve delivery", "domain":"core",
        "since":"2026-12-01T00:00:00Z",
        "improvement":{"loop_metric":"run_success", "counterweight":"cards_published_unaided", "baseline_percent":50},
        "key_results":[{"id":"success", "metric":"run_success", "target_percent":90}, {"id":"cards", "metric":"cards_published_unaided", "target_percent":60}]
    }]}).to_string())?;
    sqlx::query("INSERT INTO public.factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000002','org','p1','work','[]','[]','{}','{\"objectiveId\":\"delivery\"}','owner','2026-12-01','2026-12-01')").execute(&pool).await?;
    end(&pool, "one", "2026-12-22T15:00:00Z", ("complete", None), None).await;
    end(&pool, "two", "2026-12-22T16:00:00Z", ("error", None), None).await;
    sqlx::query("UPDATE scarlett.event SET work_item_id='00000000-0000-4000-8000-000000000002' WHERE run_id IN ('one','two')").execute(&pool).await?;
    sqlx::query("INSERT INTO public.factory_improvement_decisions (org_id, project_id, objective_id, objective_since, decision, decided_by, decided_at) VALUES ('org', 'p1', 'delivery', '2026-12-01', 'change', 'owner', '2026-12-22'), ('org', 'p2', 'delivery', '2026-12-01', 'keep', 'other', '2026-12-23'), ('org', 'p1', 'delivery', '2026-12-01', 'roll_back', 'owner', '2026-12-24')").execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, Some(&path), "org", "p1", Some(day("2026-12-23")), (at("2026-12-29T20:00:00Z"), &zone)).await?;
    let item = &value.weekly_improvements[0];
    assert_eq!(item.target_percent, Some(90.0));
    assert_eq!(item.result_percent, Some(50.0));
    assert_eq!(item.counterweight_percent, None);
    assert_eq!(item.counterweight_floor_percent, 50.0);
    assert_eq!(item.decision, Some(scarlett_core::daily::reviews::ImprovementDecision::Change));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn weekly_feedback_uses_last_complete_local_week_and_project(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives": []}).to_string())?;
    for (project, verdict, when) in [
        ("p1", "needs_work", "2026-12-21T14:00:00Z"),
        ("p1", "meets_expectation", "2026-12-23T14:00:00Z"),
        ("p1", "needs_work", "2026-12-28T14:00:00Z"),
        ("p2", "needs_work", "2026-12-24T14:00:00Z"),
    ] {
        sqlx::query("INSERT INTO public.factory_goal_assessment_history (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at) VALUES ('org', $1, 'delivery', 'quality', '2026-01-01', 'owner', $2, $3)")
            .bind(project).bind(verdict).bind(at(when)).execute(&pool).await?;
    }
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, Some(&path), "org", "p1", None, (at("2026-12-29T20:00:00Z"), &zone)).await?;
    assert_eq!(value.weekly_feedback.len(), 1);
    assert_eq!(value.weekly_feedback[0].assessment.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    assert_eq!(value.weekly_feedback[0].assessment.assessed_at, at("2026-12-23T14:00:00Z"));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn constraint_tracks_the_same_station_across_completed_weeks(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    for (project, start, station, hours) in [
        ("p1", "2026-11-24T14:00:00Z", "pr-review", 1),
        ("p1", "2026-12-01T14:00:00Z", "pr-review", 2),
        ("p1", "2026-12-08T14:00:00Z", "pr-review", 3),
        ("p1", "2026-12-08T14:00:00Z", "execute", 6),
        ("p1", "2026-12-15T14:00:00Z", "pr-review", 4),
        ("p1", "2026-12-16T14:00:00Z", "pr-review", 3),
        ("p1", "2026-12-17T14:00:00Z", "execute", 6),
        ("p1", "2026-12-22T14:00:00Z", "execute", 8),
        ("p2", "2026-12-15T14:00:00Z", "execute", 10),
    ] {
        let start = at(start);
        let finish = start + chrono::Duration::hours(hours);
        let history = json!([
            {"stage": station, "enteredAt": start.to_rfc3339(), "exitedAt": finish.to_rfc3339()},
            {"stage": "done", "enteredAt": finish.to_rfc3339()}
        ]);
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES (gen_random_uuid(), 'org', $1, gen_random_uuid()::text, '[]', $2, '{}', 'local', $3, $3)",
        )
        .bind(project)
        .bind(history)
        .bind(start)
        .execute(&pool)
        .await?;
    }
    let review = serde_json::to_value(read(&pool, None, None).await?)?;
    let constraint = &review["weeklyConstraint"];
    assert_eq!(constraint["board"], "work");
    assert_eq!(constraint["phase"], "pr-review");
    let weeks = constraint["weeks"].as_array().ok_or("expected JSON array")?;
    assert_eq!(weeks[0]["to"], "2026-12-21T14:00:00Z");
    let waits: Vec<_> = weeks.iter().map(|week| week["waitMs"].as_i64()).collect();
    assert_eq!(
        waits,
        [
            Some(25_200_000),
            Some(10_800_000),
            Some(7_200_000),
            Some(3_600_000)
        ]
    );
    assert!(
        constraint["proposedFix"]
            .as_str().ok_or("expected JSON string")?
            .contains("work / pr-review")
    );
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn monthly_review_uses_calendar_cutoffs_and_goal_targets(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    let objective = |id: &str, project: &str, since: &str| {
        json!({
            "id": id, "factory_project_id": project, "title": id, "domain": "core", "since": since,
            "key_results": [{"id": format!("{id}-success"), "metric": "run_success", "target_percent": 75}]
        })
    };
    let file = json!({"objectives": [
        objective("delivery", "p1", "2026-11-01T14:00:00Z"),
        objective("new", "p1", "2026-12-01T14:00:00Z"),
        objective("future", "p1", "2027-01-01T14:00:00Z"),
        objective("foreign", "p2", "2026-11-01T14:00:00Z")
    ]});
    std::fs::write(&path, file.to_string())?;
    for (id, date, outcome) in [
        ("nov", "2026-11-30T14:00:00Z", "error"),
        ("dec-start", "2026-12-01T14:00:00Z", "complete"),
        ("dec-end", "2027-01-01T13:59:59Z", "complete"),
        ("jan", "2027-01-01T14:00:00Z", "error"),
    ] {
        end(&pool, id, date, (outcome, None), None).await;
    }
    sqlx::query("INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, run_id, outcome) VALUES ('other', 'run_end', '2026-12-15T14:00Z', 'org', 'p2', 'other', 'error')")
        .execute(&pool)
        .await?;
    for (number, class) in [(1, "improvement"), (2, "feature"), (3, "improvement"), (4, "feature")] {
        let id = format!("aaaaaaaa-0000-4000-8000-{number:012}");
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES ($1::text::uuid,'org','p1',$1::text,'[]','[]','{}',jsonb_build_object('flowItem',$2::text),'owner',now(),now())")
            .bind(&id).bind(class).execute(&pool).await?;
        let when = match number { 1 => "2026-12-01T14:00:00Z", 2 => "2026-12-31T14:00:00Z", 3 => "2027-01-01T14:00:00Z", _ => "2026-12-01T13:59:59Z" };
        start(&pool, "p1", &format!("alloc-{number}"), &id, when).await;
    }
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let now = at("2027-01-02T20:00:00Z");
    let report = report(&pool, Some(&path), "org", "p1", None, (now, &zone))
        .await?;
    let monthly = report.monthly_goals.ok_or("expected monthly goals report")?;
    let wire = serde_json::to_value(&monthly)?;
    assert_eq!(wire["goals"][0]["keyResults"][0]["targetPercent"], 75.0);
    assert_eq!(monthly.from, at("2026-12-01T14:00:00Z"));
    assert_eq!(monthly.to, at("2027-01-01T14:00:00Z"));
    assert_eq!(monthly.improvement_share_percent, 20);
    assert_eq!(monthly.improvement_started, 1);
    assert_eq!(monthly.total_started, 2);
    assert_eq!(monthly.goals.len(), 2);
    let result = &monthly.goals[0].key_results[0];
    assert_eq!(result.target_percent, Some(75.0));
    assert_eq!(result.progress_percent.previous, Some(0.0));
    assert_eq!(result.progress_percent.value, Some(200.0 / 3.0));
    assert_eq!(result.runs.ok_or("expected monthly run counts")?.finished, 3);
    let result = &monthly.goals[1].key_results[0];
    assert_eq!(result.progress_percent.value, Some(100.0));
    assert_eq!(result.progress_percent.previous, None);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn monthly_review_includes_owner_judgment_at_each_cutoff(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{
        "id":"delivery", "factory_project_id":"p1", "title":"Delivery", "domain":"core",
        "since":"2026-11-01T14:00:00Z", "key_results":[{"id":"quality","metric":"human_judgment"}]
    }]}).to_string())?;
    for (project, verdict, when) in [
        ("p1", "needs_work", "2026-11-20T14:00:00Z"),
        ("p1", "meets_expectation", "2026-12-20T14:00:00Z"),
        ("p1", "needs_work", "2027-01-01T14:00:00Z"),
        ("p2", "needs_work", "2026-12-25T14:00:00Z"),
    ] {
        sqlx::query("INSERT INTO public.factory_goal_assessment_history (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at) VALUES ('org', $1, 'delivery', 'quality', '2026-11-01T14:00:00Z', 'owner', $2, $3)")
            .bind(project).bind(verdict).bind(at(when)).execute(&pool).await?;
    }
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, Some(&path), "org", "p1", None, (at("2027-01-02T20:00:00Z"), &zone)).await?;
    let daily = &value.goals[0].key_results[0];
    assert_eq!(daily.assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::NeedsWork);
    assert_eq!(daily.previous_assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    let week = &value.weekly_goal_comparison[0].key_results[0];
    assert_eq!(week.assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    assert_eq!(week.previous_assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    let quarter = &value.quarterly_goal_comparison[0].key_results[0];
    assert_eq!(quarter.assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    assert!(quarter.previous_assessment.is_none());
    let result = &value.monthly_goals.ok_or("expected monthly goals report")?.goals[0].key_results[0];
    assert_eq!(result.target_percent, None);
    assert_eq!(result.assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    assert_eq!(result.assessment.as_ref().ok_or("expected current assessment")?.assessor, "owner");
    assert_eq!(result.previous_assessment.as_ref().ok_or("expected current assessment")?.judgment, scarlett_core::goals::Judgment::NeedsWork);
    Ok(())
}
