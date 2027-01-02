use super::*;
use scarlett_core::goals::{Judgment, RecordAssessment};
use scarlett_runtime::goals::record_assessment;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn customer_and_employee_assessments_roll_up_to_business_outcome(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    for sql in [
        include_str!("../../../../../migrations/0511-goal-assessments.sql"),
        include_str!("../../../../../migrations/0513-goal-assessment-history.sql"),
        include_str!("../../../../../migrations/0538-goal-assessment-operations.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await?;
    }
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{
        "id":"delivery", "factory_project_id":"p1", "domain":"core", "title":"Delivery",
        "since":DateTime::from_timestamp_millis(T).ok_or("invalid fixture timestamp")?,
        "key_results":[
            {"id":"customer","metric":"human_judgment","outcome_group":"customer"},
            {"id":"employee","metric":"human_judgment","outcome_group":"employee"}
        ]
    }]}).to_string())?;
    let measure = || async {
        let mut report = serde_json::to_value(report(&pool, &path, "org", "p1").await?)?;
        Ok::<_, Box<dyn std::error::Error>>(report["goals"][0]["businessOutcome"].take())
    };
    assert_eq!(measure().await?["business"], "unmeasured");
    let mut input = RecordAssessment { objective_id: "delivery".into(), key_result_id: "customer".into(), judgment: Judgment::MeetsExpectation, run_id: None, operation_id: None };
    record_assessment(&pool, &path, "org", "p1", "owner", &input).await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(measure().await?["business"], "unmeasured");
    input.key_result_id = "employee".into();
    input.judgment = Judgment::NeedsWork;
    record_assessment(&pool, &path, "org", "p1", "owner", &input).await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(measure().await?, json!({"customer":"meets_expectation","employee":"needs_work","business":"needs_work"}));
    input.judgment = Judgment::MeetsExpectation;
    record_assessment(&pool, &path, "org", "p1", "owner", &input).await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(measure().await?["business"], "meets_expectation");
    assert_eq!(report(&pool, &path, "other", "p1").await?.goals[0].business_outcome.as_ref().ok_or("expected business outcome")?.business, scarlett_core::goals::OutcomeStatus::Unmeasured);
    Ok(())
}
#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn owner_judgment_persists_without_changing_the_automated_result(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql(include_str!("../../../../../migrations/0511-goal-assessments.sql"))
        .execute(&pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0513-goal-assessment-history.sql"))
        .execute(&pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0538-goal-assessment-operations.sql"))
        .execute(&pool).await?;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    let config = |since| -> Result<_, &str> {
        Ok(json!({"objectives": [{
            "id":"delivery", "factory_project_id":"p1", "domain":"core", "title":"Delivery",
            "since": DateTime::from_timestamp_millis(since).ok_or("invalid fixture timestamp")?,
            "key_results":[
                {"id":"quality","metric":"human_judgment"},
                {"id":"automation","metric":"run_success","target_percent":95}
            ]
        }]}))
    };
    std::fs::write(&path, config(T)?.to_string())?;
    end(&pool, "r1", "first", T + 1, "complete").await;
    let snapshot = || report(&pool, &path, "org", "p1");
    let initial = snapshot().await?;
    let results = &initial.goals[0].key_results;
    assert_eq!(results[0].target_percent, None);
    assert_eq!(results[0].assessment, None);
    assert_eq!(results[1].current_percent, Some(100.0));

    let mut request = RecordAssessment {
        objective_id: "delivery".into(),
        key_result_id: "quality".into(),
        judgment: Judgment::NeedsWork,
        run_id: None,
        operation_id: Some("assessment-1".into()),
    };
    assert!(record_assessment(&pool, &path, "org", "p2", "owner", &request)
        .await?.is_none());
    let saved = record_assessment(&pool, &path, "org", "p1", "owner", &request)
        .await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(saved.judgment, Judgment::NeedsWork);
    assert_eq!(saved.assessor, "owner");
    let retry = record_assessment(&pool, &path, "org", "p1", "owner", &request)
        .await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(retry, saved);
    let reread = snapshot().await?;
    assert_eq!(reread.goals[0].key_results[0].assessment.as_ref(), Some(&saved));
    assert_eq!(reread.goals[0].key_results[1], results[1]);
    let foreign = report(&pool, &path, "other-org", "p1").await?;
    assert_eq!(foreign.goals[0].key_results[0].assessment, None);

    request.judgment = Judgment::MeetsExpectation;
    assert!(record_assessment(&pool, &path, "org", "p1", "owner", &request).await?.is_none());
    request.operation_id = Some("assessment-2".into());
    let revised = record_assessment(&pool, &path, "org", "p1", "owner", &request)
        .await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(revised.judgment, Judgment::MeetsExpectation);
    assert!(revised.assessed_at >= saved.assessed_at);
    assert_eq!(snapshot().await?.goals[0].key_results[0].assessment, Some(revised));
    let history: Vec<String> = sqlx::query_scalar("SELECT verdict FROM public.factory_goal_assessment_history WHERE org_id='org' AND project_id='p1' ORDER BY id")
        .fetch_all(&pool).await?;
    assert_eq!(history, ["needs_work", "meets_expectation"]);
    request.key_result_id = "automation".into();
    assert!(record_assessment(&pool, &path, "org", "p1", "owner", &request)
        .await?.is_none());

    std::fs::write(&path, config(T + 100)?.to_string())?;
    assert_eq!(snapshot().await?.goals[0].key_results[0].assessment, None);
    Ok(())
}
