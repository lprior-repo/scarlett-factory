use super::*;
use scarlett_runtime::goals::{RecordOutcomeSample, outcome_samples, record_finished_check, record_outcome_sample};

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn samples_are_scoped_to_goal_item_and_revision(pool: PgPool) {
    schema(&pool).await;
    sqlx::raw_sql(include_str!("../../../../../migrations/0522-goal-outcome-samples.sql")).execute(&pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../../../migrations/0535-outcome-sample-attribution.sql")).execute(&pool).await.unwrap();
    sqlx::query("CREATE TABLE public.factory_work_items (org_id text, factory_project_id text, id text)").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.factory_work_items VALUES ('org','p1','bead')").execute(&pool).await.unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","domain":"core","title":"Delivery","since":DateTime::from_timestamp_millis(T).unwrap(),"key_results":[{"id":"quality","metric":"human_judgment"}]}]}).to_string()).unwrap();
    let mut input = RecordOutcomeSample { objective_id: "delivery".into(), key_result_id: "quality".into(), work_item_id: "bead".into(), commit_id: "parent".into(), value: 10.0, baseline_commit_id: None, expected_delta: None, budget_met: None };
    assert!(record_outcome_sample(&pool, &path, "other", "p1", &input).await.unwrap().is_none());
    let sample = record_outcome_sample(&pool, &path, "org", "p1", &input).await.unwrap().unwrap();
    assert_eq!(sample.value, 10.0);
    assert!(record_outcome_sample(&pool, &path, "org", "p1", &input).await.unwrap().is_none());
    input.commit_id = "merge".into();
    input.value = 12.0;
    input.baseline_commit_id = Some("parent".into());
    input.expected_delta = Some(2.0);
    input.budget_met = Some(false);
    let measured = record_outcome_sample(&pool, &path, "org", "p1", &input).await.unwrap().unwrap();
    let attribution = measured.attribution.unwrap();
    assert_eq!(attribution.baseline, 10.0);
    assert_eq!(attribution.delta, 2.0);
    assert_eq!(attribution.verdict, "partial");
    let stored: (Option<String>, Option<f64>, Option<bool>) = sqlx::query_as("SELECT baseline_commit_id, expected_delta, budget_met FROM public.factory_goal_outcome_samples WHERE org_id='org' AND project_id='p1' AND commit_id='merge'").fetch_one(&pool).await.unwrap();
    assert_eq!(stored, (Some("parent".into()), Some(2.0), Some(false)));
    let values: Vec<f64> = sqlx::query_scalar("SELECT value FROM public.factory_goal_outcome_samples WHERE org_id='org' AND project_id='p1' ORDER BY id").fetch_all(&pool).await.unwrap();
    assert_eq!(values, [10.0, 12.0]);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn finished_check_attributes_previous_measurement_to_delivered_item(pool: PgPool) {
    schema(&pool).await;
    for sql in [
        include_str!("../../../../../migrations/0522-goal-outcome-samples.sql"),
        include_str!("../../../../../migrations/0535-outcome-sample-attribution.sql"),
        include_str!("../../../../../migrations/0540-post-merge-checks.sql"),
        "CREATE TABLE public.factory_work_items (org_id text, factory_project_id text, id text)",
        "INSERT INTO public.factory_work_items VALUES ('org','p1','bead')",
    ] { sqlx::raw_sql(sql).execute(&pool).await.unwrap(); }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","domain":"core","title":"Delivery","since":DateTime::from_timestamp_millis(T).unwrap(),"key_results":[{"id":"speed","metric":"run_success","target_percent":90}]}]}).to_string()).unwrap();
    let parent = uuid::Uuid::new_v4();
    let child = uuid::Uuid::new_v4();
    for (id, predecessor, commit, measurement) in [(parent, None, "parent", 10.0), (child, Some(parent), "merge", 12.0)] {
        sqlx::query("INSERT INTO public.scarlett_post_merge_checks (id,org_id,project_id,run_id,work_item_id,objective_id,key_result_id,predecessor_check_id,measurement,merge_commit_sha,check_kind,status) VALUES ($1,'org','p1',gen_random_uuid(),'bead','delivery','speed',$2,$3,$4,'benchmark','passed')")
            .bind(id).bind(predecessor).bind(measurement).bind(commit).execute(&pool).await.unwrap();
    }
    assert!(record_finished_check(&pool, &path, "other", "p1", child, 2.0, true).await.unwrap().is_none());
    let result = record_finished_check(&pool, &path, "org", "p1", child, 2.0, false).await.unwrap().unwrap();
    assert_eq!(result.attribution.unwrap().verdict, "partial");
    let samples = outcome_samples(&pool, "org", "p1", "bead").await.unwrap();
    let checkpoint = samples.iter().find(|item| item.commit_id == "merge").unwrap();
    assert_eq!(checkpoint.sample.attribution.as_ref().unwrap().delta, 2.0);
    assert!(outcome_samples(&pool, "other", "p1", "bead").await.unwrap().is_empty());
}
