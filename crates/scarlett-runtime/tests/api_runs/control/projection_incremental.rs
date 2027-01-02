use super::{Command, ControlStore, Owner, PgControlStore, StandardPolicy, TestResult, gated, id, must_apply, pool, scope, start, status};
use scarlett_runtime::api_runs::{control::{Answer, QuestionId}, stages};
use serde_json::Value;

#[tokio::test]
async fn committed_passes_fold_only_new_records_and_release_completed_run() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let run = start(&pool, &scope, gated("projection-tail", "Projection tail")).await?.id;
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(scope.project()).bind(run).fetch_one(&pool).await?;
    let mut owner = Owner::new(pool.clone(), "projection-owner".into(), "test".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    let mut projector = stages::catchup::Projector::default();
    let mut total = 0usize;
    let mut previous = 0i64;
    for _ in 0..40 {
        owner.tick().await?;
        let next: i64 = sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE project_id = $1 AND run_id = $2")
            .bind(scope.project()).bind(run).fetch_one(&pool).await?;
        let pass = projector.pass(&pool, None).await?;
        assert_eq!(pass.replayed_records, usize::try_from(next - previous)?);
        assert!(pass.complete);
        total += pass.replayed_records;
        previous = next;
        let rebuilt = stages::load(&pool, &scope, run).await?.ok_or("run missing")?;
        let stored: Value = sqlx::query_scalar("SELECT stages FROM public.scarlett_run_stage_views WHERE org = $1 AND project_id = $2 AND run_id = $3")
            .bind(scope.org()).bind(scope.project()).bind(run).fetch_one(&pool).await?;
        assert_eq!(stored, serde_json::to_value(rebuilt.projection.stages)?);
        if !store.get(&scope, &id(run)?).await?.questions.is_empty() { break; }
    }
    assert!(!store.get(&scope, &id(run)?).await?.questions.is_empty());
    let question: QuestionId = "q-0-1-1".parse()?;
    must_apply(&store, &scope, run, Command::Answer { question, answer: Answer::Text("confirmed".into()) }).await;
    for _ in 0..40 {
        owner.tick().await?;
        let next: i64 = sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE project_id = $1 AND run_id = $2")
            .bind(scope.project()).bind(run).fetch_one(&pool).await?;
        let pass = projector.pass(&pool, None).await?;
        assert_eq!(pass.replayed_records, usize::try_from(next - previous)?);
        total += pass.replayed_records;
        previous = next;
        if status(&pool, run).await? == "success" { break; }
    }
    assert_eq!(status(&pool, run).await?, "success");
    assert_eq!(total, usize::try_from(previous)?);
    let rebuilt = stages::load(&pool, &scope, run).await?.ok_or("run missing")?;
    let stored: Value = sqlx::query_scalar("SELECT stages FROM public.scarlett_run_stage_views WHERE org = $1 AND project_id = $2 AND run_id = $3")
        .bind(scope.org()).bind(scope.project()).bind(run).fetch_one(&pool).await?;
    assert_eq!(stored, serde_json::to_value(rebuilt.projection.stages)?);
    let pass = projector.pass(&pool, None).await?;
    assert_eq!((pass.projected, pass.replayed_records, pass.cached_runs), (0, 0, 0));
    assert!(pass.complete);
    Ok(())
}
