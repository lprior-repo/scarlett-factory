use super::*;
use scarlett_runtime::goals::{RecordOutcomeSample, outcome_samples, record_finished_check, record_outcome_sample};

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn samples_are_scoped_to_goal_item_and_revision(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql(include_str!("../../../../../migrations/0522-goal-outcome-samples.sql")).execute(&pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0535-outcome-sample-attribution.sql")).execute(&pool).await?;
    sqlx::query("CREATE TABLE public.factory_work_items (org_id text, factory_project_id text, id text)").execute(&pool).await?;
    sqlx::query("INSERT INTO public.factory_work_items VALUES ('org','p1','bead')").execute(&pool).await?;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","domain":"core","title":"Delivery","since":DateTime::from_timestamp_millis(T).ok_or("invalid fixture timestamp")?,"key_results":[{"id":"quality","metric":"human_judgment"}]}]}).to_string())?;
    let mut input = RecordOutcomeSample { objective_id: "delivery".into(), key_result_id: "quality".into(), work_item_id: "bead".into(), commit_id: "parent".into(), value: 10.0, baseline_commit_id: None, expected_delta: None, budget_met: None };
    assert!(record_outcome_sample(&pool, &path, "other", "p1", &input).await?.is_none());
    let sample = record_outcome_sample(&pool, &path, "org", "p1", &input).await?.ok_or("expected recorded goal evidence")?;
    assert_eq!(sample.value, 10.0);
    assert!(record_outcome_sample(&pool, &path, "org", "p1", &input).await?.is_none());
    input.commit_id = "merge".into();
    input.value = 12.0;
    input.baseline_commit_id = Some("parent".into());
    input.expected_delta = Some(2.0);
    input.budget_met = Some(false);
    let measured = record_outcome_sample(&pool, &path, "org", "p1", &input).await?.ok_or("expected recorded goal evidence")?;
    let attribution = measured.attribution.ok_or("expected outcome attribution")?;
    assert_eq!(attribution.baseline, 10.0);
    assert_eq!(attribution.delta, 2.0);
    assert_eq!(attribution.verdict, "partial");
    let stored: (Option<String>, Option<f64>, Option<bool>) = sqlx::query_as("SELECT baseline_commit_id, expected_delta, budget_met FROM public.factory_goal_outcome_samples WHERE org_id='org' AND project_id='p1' AND commit_id='merge'").fetch_one(&pool).await?;
    assert_eq!(stored, (Some("parent".into()), Some(2.0), Some(false)));
    let values: Vec<f64> = sqlx::query_scalar("SELECT value FROM public.factory_goal_outcome_samples WHERE org_id='org' AND project_id='p1' ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(values, [10.0, 12.0]);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn finished_check_attributes_previous_measurement_to_delivered_item(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    for sql in [
        include_str!("../../../../../migrations/0522-goal-outcome-samples.sql"),
        include_str!("../../../../../migrations/0535-outcome-sample-attribution.sql"),
        include_str!("../../../../../migrations/0540-post-merge-checks.sql"),
        "CREATE TABLE public.factory_work_items (org_id text, factory_project_id text, id text)",
        "INSERT INTO public.factory_work_items VALUES ('org','p1','bead')",
    ] { sqlx::raw_sql(sql).execute(&pool).await?; }
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","domain":"core","title":"Delivery","since":DateTime::from_timestamp_millis(T).ok_or("invalid fixture timestamp")?,"key_results":[{"id":"speed","metric":"run_success","target_percent":90}]}]}).to_string())?;
    let parent = uuid::Uuid::new_v4();
    let child = uuid::Uuid::new_v4();
    for (id, predecessor, commit, measurement) in [(parent, None, "parent", 10.0), (child, Some(parent), "merge", 12.0)] {
        sqlx::query("INSERT INTO public.scarlett_post_merge_checks (id,org_id,project_id,run_id,work_item_id,objective_id,key_result_id,predecessor_check_id,measurement,merge_commit_sha,check_kind,status) VALUES ($1,'org','p1',gen_random_uuid(),'bead','delivery','speed',$2,$3,$4,'benchmark','passed')")
            .bind(id).bind(predecessor).bind(measurement).bind(commit).execute(&pool).await?;
    }
    assert!(record_finished_check(&pool, &path, "other", "p1", child, 2.0, true).await?.is_none());
    let (result, replay) = tokio::try_join!(
        record_finished_check(&pool, &path, "org", "p1", child, 2.0, false),
        record_finished_check(&pool, &path, "org", "p1", child, 2.0, false),
    )?;
    let result = result.ok_or("expected recorded finished-check sample")?;
    assert_eq!(result.attribution.ok_or("expected outcome attribution")?.verdict, "partial");
    let replay = replay.ok_or("expected replayed finished-check sample")?;
    assert_eq!(replay.sampled_at, result.sampled_at);
    assert!(record_finished_check(&pool, &path, "org", "p1", child, 2.0, true).await.is_err());
    let samples = outcome_samples(&pool, "org", "p1", "bead").await?;
    assert_eq!(samples.len(), 2);
    let checkpoint = samples.iter().find(|item| item.commit_id == "merge").ok_or("missing merge checkpoint")?;
    assert_eq!(checkpoint.sample.attribution.as_ref().ok_or("expected outcome attribution")?.delta, 2.0);
    assert!(outcome_samples(&pool, "other", "p1", "bead").await?.is_empty());

    let alternate_parent: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO public.scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,objective_id,key_result_id,measurement,merge_commit_sha,check_kind,status)
         VALUES ('org','p1',gen_random_uuid(),'bead','delivery','speed',11,'alternate-parent','benchmark','passed') RETURNING id",
    ).fetch_one(&pool).await?;
    let competing_check: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO public.scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,objective_id,key_result_id,predecessor_check_id,measurement,merge_commit_sha,check_kind,status)
         VALUES ('org','p1',gen_random_uuid(),'bead','delivery','speed',$1,12,'merge','benchmark','passed') RETURNING id",
    ).bind(alternate_parent).fetch_one(&pool).await?;
    assert!(record_finished_check(&pool, &path, "org", "p1", competing_check, 2.0, false).await.is_err());
    assert_eq!(outcome_samples(&pool, "org", "p1", "bead").await?.len(), 2);
    Ok(())
}
