use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn weekly_feedback_uses_last_complete_local_week_and_project(pool: PgPool) {
    schema(&pool).await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives": []}).to_string()).unwrap();
    for (project, verdict, when) in [
        ("p1", "needs_work", "2026-12-21T14:00:00Z"),
        ("p1", "meets_expectation", "2026-12-23T14:00:00Z"),
        ("p1", "needs_work", "2026-12-28T14:00:00Z"),
        ("p2", "needs_work", "2026-12-24T14:00:00Z"),
    ] {
        sqlx::query("INSERT INTO public.factory_goal_assessment_history (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at) VALUES ('org', $1, 'delivery', 'quality', '2026-01-01', 'owner', $2, $3)")
            .bind(project).bind(verdict).bind(at(when)).execute(&pool).await.unwrap();
    }
    let zone = FixedOffset::west_opt(6 * 3600).unwrap();
    let value = report(&pool, Some(&path), "org", "p1", None, (at("2026-12-29T20:00:00Z"), &zone)).await.unwrap();
    assert_eq!(value.weekly_feedback.len(), 1);
    assert_eq!(value.weekly_feedback[0].assessment.judgment, scarlett_core::goals::Judgment::MeetsExpectation);
    assert_eq!(value.weekly_feedback[0].assessment.assessed_at, at("2026-12-23T14:00:00Z"));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn constraint_tracks_the_same_station_across_completed_weeks(pool: PgPool) {
    schema(&pool).await;
    for (project, start, station, hours) in [
        ("p1", "2026-11-24T14:00:00Z", "pr-review", 1),
        ("p1", "2026-12-01T14:00:00Z", "pr-review", 2),
        ("p1", "2026-12-08T14:00:00Z", "pr-review", 3),
        ("p1", "2026-12-08T14:00:00Z", "execute", 6),
        ("p1", "2026-12-15T14:00:00Z", "pr-review", 4),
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
        .await
        .unwrap();
    }
    let review = serde_json::to_value(read(&pool, None, None).await.unwrap()).unwrap();
    let constraint = &review["weeklyConstraint"];
    assert_eq!(constraint["board"], "work");
    assert_eq!(constraint["phase"], "pr-review");
    let weeks = constraint["weeks"].as_array().unwrap();
    assert_eq!(weeks[0]["to"], "2026-12-21T14:00:00Z");
    let waits: Vec<_> = weeks.iter().map(|week| week["waitMs"].as_i64()).collect();
    assert_eq!(
        waits,
        [
            Some(14_400_000),
            Some(10_800_000),
            Some(7_200_000),
            Some(3_600_000)
        ]
    );
    assert!(
        constraint["proposedFix"]
            .as_str()
            .unwrap()
            .contains("work / pr-review")
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn monthly_review_uses_calendar_cutoffs_and_goal_targets(pool: PgPool) {
    schema(&pool).await;
    let directory = tempfile::tempdir().unwrap();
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
    std::fs::write(&path, file.to_string()).unwrap();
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
        .await
        .unwrap();
    let zone = FixedOffset::west_opt(6 * 3600).unwrap();
    let now = at("2027-01-02T20:00:00Z");
    let report = report(&pool, Some(&path), "org", "p1", None, (now, &zone))
        .await
        .unwrap();
    let monthly = report.monthly_goals.unwrap();
    let wire = serde_json::to_value(&monthly).unwrap();
    assert_eq!(wire["goals"][0]["keyResults"][0]["targetPercent"], 75.0);
    assert_eq!(monthly.from, at("2026-12-01T14:00:00Z"));
    assert_eq!(monthly.to, at("2027-01-01T14:00:00Z"));
    assert_eq!(monthly.goals.len(), 2);
    let result = &monthly.goals[0].key_results[0];
    assert_eq!(result.target_percent, 75.0);
    assert_eq!(result.progress_percent.previous, Some(0.0));
    assert_eq!(result.progress_percent.value, Some(200.0 / 3.0));
    assert_eq!(result.runs.unwrap().finished, 3);
    let result = &monthly.goals[1].key_results[0];
    assert_eq!(result.progress_percent.value, Some(100.0));
    assert_eq!(result.progress_percent.previous, None);
}
