use super::*;
use scarlett_runtime::goals::{RecordOutcomeSample, record_outcome_sample};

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
