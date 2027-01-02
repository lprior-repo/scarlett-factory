use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{owner, steps::results, store::steps};
use serde_json::json;

use super::agent_api_support::{budget, owner as driver, status, PROJECT, Test};

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn failed_step_detail_preserves_safe_diagnostic_after_owner_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes: {work: {step: model, config: {prompt: go}}}";
    let run = owner::start_yaml(pool, PROJECT, "diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "diagnostic-first").await?;
    first.tick().await?;
    let claim = steps::claim(pool, "model", "agent_api", "diagnostic-worker", 30_000)
        .await?
        .ok_or("step not queued")?;
    let mut outcome = Outcome::new(Status::Failure, json!(null));
    outcome.class = Some("model_failed".into());
    outcome.message = Some("Model service rejected the request".into());
    assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
    for _ in 0..16 {
        first.tick().await?;
        if status(pool, run).await? != "running" { break; }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "failed");
    assert_eq!(before["outcomes"][0]["error"], json!({
        "code": "model_failed", "path": "work", "message": "Model service rejected the request"
    }));
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "diagnostic-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["outcomes"][0]["error"], before["outcomes"][0]["error"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn empty_failure_diagnostic_has_stable_fallback_after_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "empty-diagnostic", "nodes: {work: {step: model, config: {prompt: go}}}", json!({})).await?;
    let mut first = driver(pool, run, "empty-first").await?;
    for _ in 0..100 {
        first.tick().await?;
        if let Some(claim) = steps::claim(pool, "model", PROJECT, "empty-worker", 30_000).await? {
            let mut outcome = Outcome::new(Status::Failure, json!(null));
            outcome.class = Some(" ".into());
            outcome.message = Some(String::new());
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        if status(pool, run).await? != "running" { break; }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "failed");
    assert_eq!(before["outcomes"][0]["error"], json!({"code": "step_failed", "path": "work", "message": "Step failed"}));
    assert_eq!(before["step_failures"][0]["code"], "step_failed");
    assert_eq!(before["step_failures"][0]["message"], "Step failed");
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "empty-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retry_failure_remains_visible_after_success_and_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes: {work: {step: model, config: {prompt: go}, retry: {attempts: 2, delay: 1ms, factor: 1}}}";
    let run = owner::start_yaml(pool, PROJECT, "retry-diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "retry-first").await?;
    let mut attempts = 0;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "retry-worker", 30_000).await? {
            attempts += 1;
            let mut outcome = if attempts == 1 {
                Outcome::new(Status::Failure, json!(null))
            } else {
                Outcome::new(Status::Success, json!("done"))
            };
            if attempts == 1 {
                outcome.class = Some("model_failed".into());
                outcome.message = Some("Model service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(attempts, 2);
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    assert_eq!(before["step_failures"].as_array().map(Vec::len), Some(1));
    assert_eq!(before["step_failures"][0]["code"], "model_failed");
    assert_eq!(before["step_failures"][0]["path"], "work");
    assert_eq!(before["step_failures"][0]["message"], "Model service unavailable");
    assert_eq!(before["step_failures"][0]["attempt"], 1);
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "retry-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn successful_nested_retry_remains_visible_after_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  nested:\n    step: workflow\n    config:\n      workflow: |\n        nodes:\n          inner:\n            step: workflow\n            config:\n              workflow: |\n                nodes: {work: {step: model, config: {prompt: go}, retry: {attempts: 2, delay: 1ms, factor: 1}}}\n";
    let run = owner::start_yaml(pool, PROJECT, "nested-retry", source, json!({})).await?;
    let mut first = driver(pool, run, "nested-retry-first").await?;
    let mut attempts = 0;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "nested-retry-worker", 30_000).await? {
            attempts += 1;
            let mut outcome = if attempts == 1 {
                Outcome::new(Status::Failure, json!(null))
            } else {
                Outcome::new(Status::Success, json!("done"))
            };
            if attempts == 1 {
                outcome.class = Some("model_failed".into());
                outcome.message = Some("Model service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("WITH RECURSIVE family AS (SELECT run_id FROM flow.run WHERE project_id=$1 AND run_id=$2 UNION ALL SELECT r.run_id FROM flow.run r JOIN family f ON r.parent_run=f.run_id WHERE r.project_id=$1) UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id IN (SELECT run_id FROM family) AND kind='retry'")
            .bind(PROJECT).bind(run).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(attempts, 2);
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    let failures = before["step_failures"].as_array().ok_or("missing failures")?;
    assert!(failures.iter().any(|failure| failure["path"] == "nested.inner.work"
        && failure["code"] == "model_failed"
        && failure["message"] == "Model service unavailable"
        && failure["attempt"] == 1));
    sqlx::query("WITH RECURSIVE family AS (SELECT run_id FROM flow.run WHERE project_id=$1 AND run_id=$2 UNION ALL SELECT r.run_id FROM flow.run r JOIN family f ON r.parent_run=f.run_id WHERE r.project_id=$1) UPDATE flow.run SET finished_at=now()-interval '2 days' WHERE project_id=$1 AND run_id IN (SELECT run_id FROM family WHERE run_id<>$2)")
        .bind(PROJECT).bind(run).execute(pool).await?;
    scarlett_runtime::flow::store::retention::purge(pool, 60 * 60 * 1000, 100).await?;
    let retained = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(retained["step_failures"], before["step_failures"]);
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "nested-retry-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["step_failures"], before["step_failures"]);
    sqlx::query("UPDATE flow.run SET finished_at=now()-interval '2 days' WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(run).execute(pool).await?;
    scarlett_runtime::flow::store::retention::purge(pool, 60 * 60 * 1000, 1).await?;
    let retained = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(retained["step_failures"], before["step_failures"]);
    Ok(())
}
#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn nested_large_retry_history_survives_owner_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  nested:\n    step: workflow\n    config:\n      workflow: |\n        nodes: {work: {step: model, config: {prompt: go}, retry: {attempts: 40, delay: 1ms, factor: 1}}}\n";
    let run = owner::start_yaml(pool, PROJECT, "large-nested-retry", source, json!({})).await?;
    let mut first = driver(pool, run, "large-first").await?;
    let message = "Service unavailable ".repeat(400);
    let mut attempts = 0;
    for _ in 0..2000 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "large-worker", 30_000).await? {
            attempts += 1;
            let mut outcome = if attempts < 40 { Outcome::new(Status::Failure, json!(null)) } else { Outcome::new(Status::Success, json!("done")) };
            if attempts < 40 {
                outcome.class = Some("model_failed".into());
                outcome.message = Some(message.clone());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer t SET due_at=clock_timestamp()-interval '1 second' FROM flow.run r WHERE t.run_id=r.run_id AND r.project_id=$1 AND (r.run_id=$2 OR r.parent_run=$2) AND t.kind='retry'")
            .bind(PROJECT).bind(run).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(attempts, 40);
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    let failures = before["step_failures"].as_array().ok_or("missing failures")?;
    assert_eq!(failures.len(), 39);
    for (index, failure) in failures.iter().enumerate() {
        assert_eq!(failure["path"], "nested.work");
        assert_eq!(failure["code"], "model_failed");
        assert_eq!(failure["message"], message);
        assert_eq!(failure["attempt"], index + 1);
    }
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "large-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn restarted_root_preserves_failures_from_prior_execution() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  work:\n    step: model\n    config: {prompt: go}\n    retry: {attempts: 2, delay: 1ms, factor: 1}\n    next: {to: done, restart: true}\n  done: {step: noop}\n";
    let run = owner::start_yaml(pool, PROJECT, "root-restart-diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "root-restart-first").await?;
    let mut attempts = 0;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "root-restart-worker", 30_000).await? {
            attempts += 1;
            let mut outcome = Outcome::new(if attempts == 1 { Status::Failure } else { Status::Success }, json!(null));
            if attempts == 1 {
                outcome.class = Some("model_failed".into());
                outcome.message = Some("Model service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(attempts, 2);
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    assert!(before["step_failures"].as_array().ok_or("missing failures")?.iter().any(|entry|
        entry["path"] == "work" && entry["code"] == "model_failed" && entry["message"] == "Model service unavailable" && entry["execution"] == 0));
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "root-restart-second").await?;
    second.tick().await?;
    assert_eq!(owner::inspect(pool, PROJECT, run).await?["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn nested_restart_preserves_prior_execution_failures_after_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  nested:\n    step: workflow\n    config:\n      workflow: |\n        nodes:\n          work:\n            step: model\n            config: {prompt: go}\n            retry: {attempts: 2, delay: 1ms, factor: 1}\n            next: {to: done, restart: true}\n          done: {step: noop}\n";
    let run = owner::start_yaml(pool, PROJECT, "nested-restart-diagnostics", source, json!({})).await?;
    let mut first = driver(pool, run, "nested-restart-first").await?;
    let mut attempts = 0;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "nested-restart-worker", 30_000).await? {
            attempts += 1;
            let mut outcome = if attempts == 1 { Outcome::new(Status::Failure, json!(null)) } else { Outcome::new(Status::Success, json!("done")) };
            if attempts == 1 {
                outcome.class = Some("model_failed".into());
                outcome.message = Some("Model service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer t SET due_at=clock_timestamp()-interval '1 second' FROM flow.run r WHERE t.run_id=r.run_id AND r.project_id=$1 AND r.parent_run=$2 AND t.kind='retry'")
            .bind(PROJECT).bind(run).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(attempts, 2);
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    let failures = before["step_failures"].as_array().ok_or("missing failures")?;
    assert!(failures.iter().any(|failure| failure["path"] == "nested.work" && failure["code"] == "model_failed" && failure["message"] == "Model service unavailable" && failure["attempt"] == 1));
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "nested-restart-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn nested_failure_detail_survives_owner_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  nested:\n    step: workflow\n    config:\n      workflow: |\n        nodes: {work: {step: model, config: {prompt: go}}}\n";
    let run = owner::start_yaml(pool, PROJECT, "nested-diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "nested-first").await?;
    let mut completed = false;
    for _ in 0..100 {
        first.tick().await?;
        if let Some(claim) = steps::claim(pool, "model", "agent_api", "nested-worker", 30_000).await? {
            let mut outcome = Outcome::new(Status::Failure, json!(null));
            outcome.class = Some("model_failed".into());
            outcome.message = Some("Model service rejected the request".into());
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
            completed = true;
        }
        if status(pool, run).await? == "failed" { break; }
    }
    assert!(completed);
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "failed");
    assert_eq!(before["outcomes"][0]["child_errors"], json!([{
        "code": "model_failed", "path": "nested.work", "message": "Model service rejected the request"
    }]));
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "nested-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["outcomes"][0]["child_errors"], before["outcomes"][0]["child_errors"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn parallel_retry_failures_survive_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  start: {step: noop, parallel: [left, right]}\n  left: {step: model, config: {prompt: left}, retry: {attempts: 2, delay: 1ms, factor: 1}}\n  right: {step: model, config: {prompt: right}, retry: {attempts: 2, delay: 1ms, factor: 1}}\n";
    let run = owner::start_yaml(pool, PROJECT, "parallel-diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "parallel-diagnostic-first").await?;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "parallel-diagnostic-worker", 30_000).await? {
            let mut outcome = Outcome::new(if claim.key.attempt == 1 { Status::Failure } else { Status::Success }, json!(null));
            if claim.key.attempt == 1 {
                outcome.class = Some("service_unavailable".into());
                outcome.message = Some("Service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    let failures = before["step_failures"].as_array().ok_or("missing failures")?;
    for path in ["left", "right"] {
        assert!(failures.iter().any(|entry| entry["path"] == path && entry["code"] == "service_unavailable" && entry["message"] == "Service unavailable"));
    }
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "parallel-diagnostic-second").await?;
    second.tick().await?;
    assert_eq!(owner::inspect(pool, PROJECT, run).await?["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn iteration_retry_failures_survive_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "entry: each\nfinish: joined\nnodes:\n  each:\n    step: model\n    config: {prompt: go}\n    retry: {attempts: 2, delay: 1ms, factor: 1}\n    for_each: {items: [1, 2], parallel: true, max_parallel: 2, until: joined}\n    next: joined\n  joined: {step: noop}\n";
    let run = owner::start_yaml(pool, PROJECT, "iteration-diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "iteration-diagnostic-first").await?;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "iteration-diagnostic-worker", 30_000).await? {
            let mut outcome = Outcome::new(if claim.key.attempt == 1 { Status::Failure } else { Status::Success }, json!(null));
            if claim.key.attempt == 1 {
                outcome.class = Some("service_unavailable".into());
                outcome.message = Some("Service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    let failures = before["step_failures"].as_array().ok_or("missing failures")?;
    let matches: Vec<_> = failures.iter().filter(|entry| entry["path"] == "each" && entry["code"] == "service_unavailable" && entry["message"] == "Service unavailable").collect();
    assert_eq!(matches.len(), 2);
    assert_ne!(matches[0]["firing"], matches[1]["firing"]);
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "iteration-diagnostic-second").await?;
    second.tick().await?;
    assert_eq!(owner::inspect(pool, PROJECT, run).await?["step_failures"], before["step_failures"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn loop_retry_failures_survive_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "entry: work\nfinish: done\nnodes:\n  work:\n    step: model\n    join: any\n    config: {prompt: go}\n    budget: {max_firings: 2}\n    retry: {attempts: 2, delay: 1ms, factor: 1}\n    select:\n      - {when: '${{ generation < 1 }}', to: work, back: true}\n      - {to: done}\n  done: {step: noop}\n";
    let run = owner::start_yaml(pool, PROJECT, "loop-diagnostic", source, json!({})).await?;
    let mut first = driver(pool, run, "loop-diagnostic-first").await?;
    for _ in 0..200 {
        first.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "loop-diagnostic-worker", 30_000).await? {
            let mut outcome = Outcome::new(if claim.key.attempt == 1 { Status::Failure } else { Status::Success }, json!(null));
            if claim.key.attempt == 1 {
                outcome.class = Some("service_unavailable".into());
                outcome.message = Some("Service unavailable".into());
            }
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
        }
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    let failures = before["step_failures"].as_array().ok_or("missing failures")?;
    let matches: Vec<_> = failures.iter().filter(|entry| entry["path"] == "work" && entry["code"] == "service_unavailable" && entry["message"] == "Service unavailable").collect();
    assert_eq!(matches.len(), 2);
    assert_ne!(matches[0]["firing"], matches[1]["firing"]);
    let shard = super::agent_api_support::shard_of(pool, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, run, "loop-diagnostic-second").await?;
    second.tick().await?;
    assert_eq!(owner::inspect(pool, PROJECT, run).await?["step_failures"], before["step_failures"]);
    Ok(())
}
