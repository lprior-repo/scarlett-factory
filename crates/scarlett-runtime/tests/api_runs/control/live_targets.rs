use super::*;
use scarlett_runtime::flow::store::steps;

async fn live_model(key: &str) -> Result<(PgPool, Scope, PgControlStore, Uuid), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, 1000) ON CONFLICT (project_id) DO NOTHING")
        .bind(scope.project()).execute(&pool).await?;
    let mut input = request(key, key);
    input.source = "nodes: {writer: {step: model, config: {prompt: 'Write', session: true}}}".to_owned();
    let run = start(&pool, &api_scope, input).await?.id;
    let store = PgControlStore::new(pool.clone());
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(scope.project()).bind(run).fetch_one(&pool).await?;
    let policy = StandardPolicy { model_cost: 50, ..StandardPolicy::default() };
    let mut owner = Owner::new(pool.clone(), format!("owner-{key}"), "target-machine".to_owned(), policy);
    assert!(owner.claim(shard).await?);
    for _ in 0..8 {
        owner.tick().await?;
        if let Some(claim) = steps::claim(&pool, "model", "target-machine", "target-worker", 30_000).await? {
            assert_eq!(claim.key.run_id, run);
            return Ok((pool, scope, store, run));
        }
    }
    Err("model stage did not start".into())
}

#[tokio::test]
async fn steering_a_stage_that_is_not_live_is_rejected() -> TestResult {
    let (pool, scope, store, run) = live_model("missing-stage").await?;
    let result = apply(&store, &scope, run, Command::Steer { text: "change".to_owned(), stage: Some("other".to_owned()), interrupt: false }).await;
    assert!(matches!(result, Err(ControlError::Conflict { code: Some("no_such_stage"), .. })));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run_signal WHERE run_id = $1").bind(run).fetch_one(&pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn steering_and_interrupting_resolve_the_same_named_or_default_stage() -> TestResult {
    for (key, named, interrupt) in [("named-steer", true, false), ("named-interrupt", true, true), ("default-steer", false, false), ("default-interrupt", false, true)] {
        let (pool, scope, store, run) = live_model(key).await?;
        let stage = named.then(|| "writer".to_owned());
        let command = if interrupt { Command::Interrupt { text: None, stage } } else { Command::Steer { text: "change".to_owned(), stage, interrupt: false } };
        let applied = apply(&store, &scope, run, command).await?;
        assert!(matches!(applied.result, ResultKind::Control(_)));
        let target: String = sqlx::query_scalar("SELECT stage FROM flow.run_signal WHERE run_id=$1")
            .bind(run).fetch_one(&pool).await?;
        assert_eq!(target, "writer");
    }
    Ok(())
}
