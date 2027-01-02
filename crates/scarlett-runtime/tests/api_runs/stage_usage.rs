use crate::support::{TestResult, pool, request, scope};
use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::api_runs::{Scope, control::Actor, stages, start};
use scarlett_runtime::flow::{
    owner::{Owner, StandardPolicy},
    steps::{failure, results},
    store::{steps, types::StepKey},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[path = "stage_usage/context_window.rs"]
mod context_window;
#[path = "stage_usage/fallback.rs"]
mod fallback;

const SOURCE: &str = "finish: summarize\nnodes: {summarize: {step: model, config: {prompt: 'Summarize this input'}, retry: {attempts: 2, initial: 0, jitter: false}}}";
const CHAIN_SOURCE: &str = "entry: first\nfinish: second\nnodes: {first: {step: model, config: {prompt: 'First'}, next: second}, second: {step: model, config: {prompt: 'Second', input: 'first'}}}";
const MACHINE: &str = "usage-machine";

async fn complete(
    pool: &PgPool,
    project: &Scope,
    route: Option<&str>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    complete_attempts(pool, project, &[route]).await
}

async fn complete_chain(pool: &PgPool, project: &Scope) -> Result<Uuid, Box<dyn std::error::Error>> {
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, 1000)")
        .bind(project.project())
        .execute(pool)
        .await?;
    let mut input = request("stage-usage-chain", "Stage usage chain");
    input.source = CHAIN_SOURCE.to_owned();
    let run = start(pool, project, input).await?.id;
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
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2")
        .bind(run)
        .bind(project.project())
        .fetch_one(pool)
        .await?;
    let policy = StandardPolicy { model_cost: 50, ..StandardPolicy::default() };
    let mut driver = Owner::new(pool.clone(), "usage-owner".into(), MACHINE.into(), policy);
    assert!(driver.claim(shard).await?);
    for route in [Some("first"), Some("second")] {
        let mut claimed = None;
        for _ in 0..8 {
            driver.tick().await?;
            claimed = steps::claim(pool, "model", MACHINE, "usage-worker", 30_000).await?;
            if claimed.is_some() {
                break;
            }
        }
        let claim = claimed.ok_or("model step not ready")?;
        assert_eq!(claim.key.run_id, run);
        let receipt = results::finish(claim.key, Outcome::new(Status::Success, json!("summary")))?;
        store_receipt(pool, project, claim.key, route).await?;
        assert!(steps::complete(pool, &claim, &receipt).await?);
    }
    driver.tick().await?;
    Ok(run)
}

async fn complete_attempts(
    pool: &PgPool,
    project: &Scope,
    routes: &[Option<&str>],
) -> Result<Uuid, Box<dyn std::error::Error>> {
    complete_attempts_with_metric(pool, project, routes, false).await
}

async fn complete_attempts_with_metric(
    pool: &PgPool,
    project: &Scope,
    routes: &[Option<&str>],
    metric_only: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    complete_source(pool, project, routes, metric_only, SOURCE).await
}

async fn complete_source(
    pool: &PgPool,
    project: &Scope,
    routes: &[Option<&str>],
    metric_only: bool,
    source: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, 1000)")
        .bind(project.project())
        .execute(pool)
        .await?;
    let mut input = request("stage-usage", "Stage usage");
    input.source = source.to_owned();
    let run = start(pool, project, input).await?.id;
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
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2")
        .bind(run)
        .bind(project.project())
        .fetch_one(pool)
        .await?;
    let policy = StandardPolicy {
        model_cost: 50,
        ..StandardPolicy::default()
    };
    let mut driver = Owner::new(pool.clone(), "usage-owner".into(), MACHINE.into(), policy);
    assert!(driver.claim(shard).await?);
    for (index, &route) in routes.iter().enumerate() {
        let mut claimed = None;
        for _ in 0..8 {
            driver.tick().await?;
            claimed = steps::claim(pool, "model", MACHINE, "usage-worker", 30_000).await?;
            if claimed.is_some() {
                break;
            }
        }
        let claim = claimed.ok_or("model step not ready")?;
        assert_eq!(claim.key.run_id, run);
        let mut outcome = if index + 1 == routes.len() {
            Outcome::new(Status::Success, json!("summary"))
        } else {
            failure("model_failed")
        };
        if metric_only {
            outcome.metrics.insert("prompt.usage".into(), json!({"input_tokens": 10000, "output_tokens": 72900}));
        }
        let receipt = results::finish(claim.key, outcome)?;
        if !metric_only {
            store_receipt(pool, project, claim.key, route).await?;
        }
        assert!(steps::complete(pool, &claim, &receipt).await?);
    }
    driver.tick().await?;
    Ok(run)
}

async fn store_receipt(
    pool: &PgPool,
    project: &Scope,
    key: StepKey,
    route: Option<&str>,
) -> TestResult {
    let inserted = sqlx::query(
        "INSERT INTO flow.model_receipt
             (run_id, execution, firing, attempt, provider, model, input_tokens,
              output_tokens, cached_input_tokens, cache_write_tokens, long_cache_write_tokens,
              reasoning_tokens, finished_at, cost_microusd)
         SELECT r.run_id, $2, $3, $4, $5, $6, 14, 7, 3, 0, 0, 2, now(), 19
         FROM flow.run r WHERE r.run_id = $1 AND r.project_id = $7
         ON CONFLICT (run_id, execution, firing, attempt) DO NOTHING",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(route.map(|_| "embedded-router"))
    .bind(route)
    .bind(project.project())
    .execute(pool)
    .await?;
    assert_eq!(inserted.rows_affected(), 1);
    Ok(())
}

async fn projection(pool: &PgPool, project: &Scope, run: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    let loaded = stages::load_with_usage(pool, project, run)
        .await?
        .ok_or("run not found")?;
    let stage = loaded.projection.stages.first().ok_or("missing stage")?;
    assert_eq!(stage.id, "summarize@1");
    Ok(stages::projection_json(stage))
}

async fn add_child_receipt(pool: &PgPool, project: &Scope, parent: Uuid) -> Result<Uuid, Box<dyn std::error::Error>> {
    let child = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version, parent_run)
         SELECT $1, p.shard, p.project_id, concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt),
                p.graph_digest, p.engine_version, p.run_id
         FROM flow.run p JOIN flow.step s ON s.run_id=p.run_id
         WHERE p.run_id=$2 AND p.project_id=$3 ORDER BY s.firing LIMIT 1",
    ).bind(child).bind(parent).bind(project.project()).execute(pool).await?;
    assert_eq!(inserted.rows_affected(), 1);
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         SELECT $1, s.execution, s.firing, s.attempt, s.shard, s.queue, s.machine, s.repeat, s.body
         FROM flow.step s WHERE s.run_id=$2 ORDER BY s.firing LIMIT 1",
    ).bind(child).bind(parent).execute(pool).await?;
    sqlx::query(
        "INSERT INTO flow.model_receipt
         (run_id, execution, firing, attempt, provider, model, input_tokens, output_tokens,
          cached_input_tokens, cache_write_tokens, long_cache_write_tokens, reasoning_tokens, finished_at, cost_microusd)
         SELECT $1, execution, firing, attempt, 'embedded-router', 'actual-model', 14, 7, 3, 0, 0, 2, now(), 19
         FROM flow.step WHERE run_id=$1",
    ).bind(child).execute(pool).await?;
    Ok(child)
}

#[tokio::test]
async fn repeated_execution_keeps_both_stage_labels() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-execution-labels")?;
    let source = "finish: build\nnodes: {build: {step: model, config: {prompt: 'Build'}}}";
    let run = complete_source(&pool, &project, &[Some("model")], false, source).await?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body, recorded_at)
         SELECT run_id, 2, first_seq, count, body, recorded_at FROM flow.record
         WHERE run_id = $1 AND execution = 0",
    ).bind(run).execute(&pool).await?;
    sqlx::query("UPDATE flow.run SET execution = 2 WHERE run_id = $1 AND project_id = $2")
        .bind(run).bind(project.project()).execute(&pool).await?;
    let loaded = stages::load(&pool, &project, run).await?.ok_or("run not found")?;
    let labels: Vec<&str> = loaded.projection.stages.iter().map(|stage| stage.id.as_str()).collect();
    assert_eq!(labels, ["build@1", "build/e2@1"]);
    Ok(())
}

#[tokio::test]
async fn finished_stage_keeps_child_and_grandchild_usage() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-nested-usage")?;
    let run = complete(&pool, &project, Some("actual-model")).await?;
    let child = add_child_receipt(&pool, &project, run).await?;
    add_child_receipt(&pool, &project, child).await?;
    let stage = projection(&pool, &project, run).await?;
    assert_eq!(stage["state"], "succeeded");
    assert_eq!(stage["usage"]["tokens"]["input"], 42);
    assert_eq!(stage["usage"]["tokens"]["output"], 21);
    assert_eq!(stage["usage"]["cost"]["usd_micros"], 57);
    assert_eq!(stage["usage_by_model"], json!([{
        "model": {"provider": "embedded-router", "model_id": "actual-model", "speed": null},
        "usage": {"tokens": {"input": 42, "output": 21, "reasoning": 6, "cache_read": 9,
                              "cache_write": 0, "long_cache_write": 0},
                  "cost": {"source": "provider", "usd_micros": 57}}
    }]));
    assert_eq!(projection(&pool, &project, run).await?, stage);
    Ok(())
}

#[tokio::test]
async fn stage_merges_root_model_breakdown_with_child_usage() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-root-breakdown")?;
    let run = complete_attempts(&pool, &project, &[Some("actual-model"), Some("other-model")]).await?;
    add_child_receipt(&pool, &project, run).await?;
    let stage = projection(&pool, &project, run).await?;
    assert_eq!(stage["state"], "succeeded");
    assert_eq!(stage["usage"]["tokens"]["input"], 42);
    assert_eq!(stage["usage"]["tokens"]["output"], 21);
    assert_eq!(stage["usage"]["cost"]["usd_micros"], 57);
    assert_eq!(stage["usage_by_model"], json!([
        {
            "model": {"provider": "embedded-router", "model_id": "actual-model", "speed": null},
            "usage": {"tokens": {"input": 28, "output": 14, "reasoning": 4, "cache_read": 6,
                                  "cache_write": 0, "long_cache_write": 0},
                      "cost": {"source": "provider", "usd_micros": 38}}
        },
        {
            "model": {"provider": "embedded-router", "model_id": "other-model", "speed": null},
            "usage": {"tokens": {"input": 14, "output": 7, "reasoning": 2, "cache_read": 3,
                                  "cache_write": 0, "long_cache_write": 0},
                      "cost": {"source": "provider", "usd_micros": 19}}
        }
    ]));
    Ok(())
}
#[tokio::test]
async fn a_finished_standalone_stage_retains_its_usage_and_model_on_reload() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-usage")?;
    let run = complete(&pool, &project, Some("actual-model")).await?;
    let first = projection(&pool, &project, run).await?;
    let expected = json!({
        "tokens": {"input": 14, "output": 7, "reasoning": 2, "cache_read": 3,
                   "cache_write": 0, "long_cache_write": 0},
        "cost": {"source": "provider", "usd_micros": 19}
    });
    assert_eq!(first["state"], "succeeded");
    assert_eq!(first["usage"], expected);
    assert_eq!(first["usage_by_model"], json!([{
        "model": {"provider": "embedded-router", "model_id": "actual-model", "speed": null},
        "usage": expected
    }]));
    assert_eq!(projection(&pool, &project, run).await?, first);
    assert!(stages::load_with_usage(&pool, &scope("other")?, run).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn a_finished_stage_keeps_usage_when_the_receipt_has_no_model_identity() -> TestResult {
    let pool = pool().await?;
    let project = scope("unknown-model")?;
    let run = complete(&pool, &project, None).await?;
    let stage = projection(&pool, &project, run).await?;
    assert_eq!(stage["state"], "succeeded");
    assert_eq!(stage["usage"]["tokens"]["input"], 14);
    assert_eq!(stage["usage"]["cost"]["usd_micros"], 19);
    assert_eq!(stage["usage_by_model"], json!([]));
    Ok(())
}

#[tokio::test]
async fn prompt_stage_keeps_usage_without_model_receipts() -> TestResult {
    let pool = pool().await?;
    let project = scope("prompt-usage")?;
    let run = complete_attempts_with_metric(&pool, &project, &[None], true).await?;
    let stage = projection(&pool, &project, run).await?;
    assert_eq!(stage["state"], "succeeded");
    assert_eq!(stage["usage"]["tokens"]["input"], 10000);
    assert_eq!(stage["usage"]["tokens"]["output"], 72900);
    assert_eq!(stage["usage_by_model"], json!([]));
    Ok(())
}

#[tokio::test]
async fn parent_stage_absorbs_descendant_usage() -> TestResult {
    let pool = pool().await?;
    let project = scope("stage-usage-parent")?;
    let run = complete_chain(&pool, &project).await?;
    let loaded = stages::load_with_usage(&pool, &project, run).await?.ok_or("run not found")?;
    let first = loaded.projection.stages.first().ok_or("missing stage")?;
    assert_eq!(first.id, "first@1");
    let stage = stages::projection_json(first);
    assert_eq!(stage["usage"]["tokens"]["input"], 28);
    assert_eq!(stage["usage"]["cost"]["usd_micros"], 38);
    assert_eq!(stage["state"], "succeeded");
    assert_eq!(stage["usage_by_model"], json!([
        {
            "model": {"provider": "embedded-router", "model_id": "first", "speed": null},
            "usage": {"tokens": {"input": 14, "output": 7, "reasoning": 2, "cache_read": 3,
                                  "cache_write": 0, "long_cache_write": 0},
                      "cost": {"source": "provider", "usd_micros": 19}}
        },
        {
            "model": {"provider": "embedded-router", "model_id": "second", "speed": null},
            "usage": {"tokens": {"input": 14, "output": 7, "reasoning": 2, "cache_read": 3,
                                  "cache_write": 0, "long_cache_write": 0},
                      "cost": {"source": "provider", "usd_micros": 19}}
        }
    ]));
    Ok(())
}

#[tokio::test]
async fn finished_stage_attributes_each_attempt_to_its_recorded_model() -> TestResult {
    let pool = pool().await?;
    let project = scope("retry-model")?;
    let run = complete_attempts(&pool, &project, &[Some("first"), Some("second")]).await?;
    let stage = projection(&pool, &project, run).await?;
    assert_eq!(stage["state"], "succeeded");
    assert_eq!(stage["usage"]["tokens"]["input"], 28);
    assert_eq!(stage["usage"]["cost"]["usd_micros"], 38);
    let models = stage["usage_by_model"].as_array().ok_or("missing models")?;
    assert_eq!(models.len(), 2);
    for (model, route) in models.iter().zip(["first", "second"]) {
        assert_eq!(model["model"]["model_id"], route);
        assert_eq!(model["usage"]["tokens"]["input"], 14);
        assert_eq!(model["usage"]["cost"]["usd_micros"], 19);
    }
    Ok(())
}
