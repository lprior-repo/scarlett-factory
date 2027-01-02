use super::*;
use axum::{Json, Router, http::StatusCode, routing::post};
use scarlett_runtime::flow::steps::{Job, Signals, StepInput, StepKind, model::Model};

#[tokio::test]
async fn fallback_preserves_each_route_usage_in_stage_projection() -> TestResult {
    let pool = pool().await?;
    let project = scope("fallback-usage")?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, 1000)")
        .bind(project.project()).execute(&pool).await?;
    let mut input = request("fallback-usage", "Fallback usage");
    input.source = "finish: summarize\nnodes: {summarize: {step: model, config: {prompt: 'question', model: primary, fallback: [backup]}}}".to_owned();
    let run = start(&pool, &project, input).await?.id;
    let mut tx = pool.begin().await?;
    use scarlett_runtime::flow::owner::{HoldChange, HoldReason, release};
    assert_eq!(
        release(
            &mut tx,
            project.project(),
            run,
            HoldReason::Submitted,
            &Actor::User("user-1".to_owned()),
        )
        .await?,
        HoldChange::Changed
    );
    tx.commit().await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1 AND project_id=$2")
        .bind(run).bind(project.project()).fetch_one(&pool).await?;
    let policy = StandardPolicy { model_cost: 50, ..StandardPolicy::default() };
    let mut owner = Owner::new(pool.clone(), "fallback-owner".into(), MACHINE.into(), policy);
    assert!(owner.claim(shard).await?);
    let mut claimed = None;
    for _ in 0..8 {
        owner.tick().await?;
        claimed = steps::claim(&pool, "model", MACHINE, "fallback-worker", 30_000).await?;
        if claimed.is_some() { break; }
    }
    let claim = claimed.ok_or("model step not ready")?;
    let app = Router::new().route("/v1/chat/completions", post(|Json(body): Json<Value>| async move {
        if body["model"] == "primary" {
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"model":"primary", "usage":{"prompt_tokens":11,"completion_tokens":3,"buyer_cost_micro":7}})))
        } else {
            (StatusCode::OK, Json(json!({"model":"backup", "usage":{"prompt_tokens":17,"completion_tokens":5,"buyer_cost_micro":13},"choices":[{"message":{"content":"answer"}}]})))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    let model = Model::new(&format!("http://{addr}"), "local".into(), pool.clone())?;
    let job: Job = serde_json::from_str(&claim.body)?;
    let outcome = model.run(StepInput { key: claim.key, claim_no: claim.claim_no, job }, Signals::default()).await;
    server.abort();
    assert_eq!(outcome.status, Status::Success);
    let receipt = results::finish(claim.key, outcome)?;
    assert!(steps::complete(&pool, &claim, &receipt).await?);
    owner.tick().await?;
    let stage = projection(&pool, &project, run).await?;
    assert_eq!(stage["usage"]["tokens"]["input"], 28);
    assert_eq!(stage["usage"]["tokens"]["output"], 8);
    assert_eq!(stage["usage"]["cost"]["usd_micros"], 20);
    let models = stage["usage_by_model"].as_array().ok_or("missing models")?;
    assert_eq!(models.len(), 2);
    for (row, name, input, output, cost) in [(0, "backup", 17, 5, 13), (1, "primary", 11, 3, 7)] {
        assert_eq!(models[row]["model"]["model_id"], name);
        assert_eq!(models[row]["usage"]["tokens"]["input"], input);
        assert_eq!(models[row]["usage"]["tokens"]["output"], output);
        assert_eq!(models[row]["usage"]["cost"]["usd_micros"], cost);
    }
    Ok(())
}
