use scarlett_runtime::flow::owner::{self, Restarted};
use serde_json::json;

use super::agent_api_support::{Fleet, PROJECT, Test, budget, lapse, result, status};

const PARALLEL: &str = r#"nodes:
  start:
    step: noop
    parallel: [double, triple]
  double:
    step: model
    config: {prompt: double, input: '${{ params.n }}'}
  triple:
    step: model
    config: {prompt: triple, input: '${{ params.n }}'}
"#;

const NESTED_ITERATIONS: &str = r#"entry: outer
finish: sink
nodes:
  outer:
    step: noop
    for_each: {items: "${{ params.items }}", parallel: true, max_parallel: 2, until: sink}
    next: inner
  inner:
    step: model
    config: {prompt: item, input: "${{ item }}"}
    for_each: {items: "${{ item }}", parallel: true, max_parallel: 2, until: sink}
    next: sink
  sink:
    step: noop
    join: all
"#;

const SUSPEND_AFTER_RESTART: &str = r#"nodes:
  prompt:
    step: model
    config: {prompt: ask, input: '${{ params.text }}'}
    next: gate
  gate:
    step: ask
    config: {question: 'approve?'}
    next: improve
  improve:
    step: model
    config: {prompt: improve, input: '${{ nodes.gate.output }}'}
"#;

const NESTED: &str = r#"nodes:
  step1:
    step: model
    config: {prompt: one, input: '${{ params.n }}'}
    next: nested
  nested:
    step: workflow
    config:
      workflow: |
        nodes:
          step2:
            step: model
            config: {prompt: two, input: '${{ params.n }}'}
            next: step3
          step3:
            step: model
            config: {prompt: three, input: '${{ nodes.step2.output }}'}
    next: step4
  step4:
    step: model
    config: {prompt: four, input: '${{ nodes.nested.output }}'}
"#;

#[tokio::test]
async fn restart_requeues_every_parallel_step_once() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", PARALLEL, json!({"params": {"n": 5}})).await?;
    let mut first = Fleet::new(pool, "o1");
    let mut held = Vec::new();
    for _ in 0..40 {
        first.tick(pool).await?;
        while let Some(claim) = scarlett_runtime::flow::store::steps::claim(pool, "model", "agent_api", "w", 30_000).await? {
            held.push(claim.key);
        }
        if held.len() == 2 {
            break;
        }
    }
    assert_eq!(held.len(), 2);
    drop(first);
    lapse(pool).await?;
    let verdict = owner::restart(pool, PROJECT, run).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: held, failed: vec![] });
    let mut second = Fleet::new(pool, "o2");
    let mut ran = second.drive(pool, run).await?;
    ran.sort();
    assert_eq!(ran, ["double", "triple"]);
    assert_eq!(status(pool, run).await?, "success");
    Ok(())
}

#[tokio::test]
async fn restart_preserves_completed_parallel_branch() -> Test {
    use scarlett_flow::engine::{Outcome, Status};
    use scarlett_runtime::flow::{steps::{Job, results}, store::steps};

    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "partial", PARALLEL, json!({"params": {"n": 5}})).await?;
    let mut first = Fleet::new(pool, "partial-first");
    let mut held = None;
    let mut completed = None;
    for _ in 0..40 {
        first.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", "agent_api", "partial-worker", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            if job.node == "double" {
                let outcome = Outcome::new(Status::Success, json!({"node": "double", "saw": 5}));
                assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
                completed = Some(claim.key);
            } else {
                assert_eq!(job.node, "triple");
                held = Some(claim.key);
            }
        }
        if completed.is_some() && held.is_some() {
            break;
        }
    }
    let completed = completed.ok_or("completed branch was not claimed")?;
    let held = held.ok_or("unfinished branch was not claimed")?;
    for _ in 0..4 {
        first.tick(pool).await?;
    }
    drop(first);
    lapse(pool).await?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "partial-second");
    assert_eq!(second.drive(pool, run).await?, ["triple"]);
    assert_eq!(status(pool, run).await?, "success");
    let report = owner::inspect(pool, PROJECT, run).await?;
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    assert_eq!(outcomes.iter().filter(|outcome| outcome["node"] == "double").count(), 1);
    assert_eq!(outcomes.iter().filter(|outcome| outcome["node"] == "triple").count(), 1);
    let claim_no: i64 = sqlx::query_scalar("SELECT claim_no FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
        .bind(completed.run_id).bind(completed.execution).bind(completed.firing).bind(completed.attempt)
        .fetch_one(pool).await?;
    assert_eq!(claim_no, 1);
    Ok(())
}

#[tokio::test]
async fn restart_keeps_completed_nested_iterations() -> Test {
    use scarlett_flow::engine::{Outcome, Status};
    use scarlett_runtime::flow::{steps::{Job, results}, store::steps};

    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "nested-partial", NESTED_ITERATIONS, json!({"params": {"items": [[1, 2], [3, 4]]}})).await?;
    let mut first = Fleet::new(pool, "nested-first");
    let mut held = None;
    let mut completed = Vec::new();
    for _ in 0..100 {
        first.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "nested-worker", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            if held.is_none() {
                held = Some(claim.key);
            } else {
                let outcome = Outcome::new(Status::Success, job.config["input"].clone());
                assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
                completed.push(claim.key);
            }
        }
        if held.is_some() && completed.len() == 3 {
            break;
        }
    }
    let held = held.ok_or("unfinished iteration was not claimed")?;
    assert_eq!(completed.len(), 3);
    for _ in 0..4 {
        first.tick(pool).await?;
    }
    drop(first);
    lapse(pool).await?;
    assert_eq!(owner::restart(pool, PROJECT, run).await?, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "nested-second");
    assert_eq!(second.drive(pool, run).await?.len(), 1);
    assert_eq!(status(pool, run).await?, "success");
    for key in completed {
        let claims: i64 = sqlx::query_scalar("SELECT claim_no FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
            .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
            .fetch_one(pool).await?;
        assert_eq!(claims, 1);
    }
    Ok(())
}

#[tokio::test]
async fn restart_preserves_completed_fanout_in_authored_loop() -> Test {
    use scarlett_flow::engine::{Outcome, Status};
    use scarlett_runtime::flow::{steps::{Job, results}, store::steps};

    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = r#"entry: batch
finish: done
nodes:
  batch:
    step: workflow
    join: any
    budget: {max_firings: 2}
    config:
      workflow: |
        entry: each
        finish: gather
        nodes:
          each:
            step: model
            config: {prompt: item, input: '${{ item }}'}
            for_each: {items: [1, 2], parallel: true, max_parallel: 2, until: gather}
            next: gather
          gather: {step: noop, join: all}
    select:
      - {when: '${{ generation < 1 }}', to: batch, back: true}
      - {to: done}
  done: {step: noop}
"#;
    let run = owner::start_yaml(pool, PROJECT, "cyclic-fanout", source, json!({})).await?;
    let mut first = Fleet::new(pool, "cyclic-first");
    let mut completed = Vec::new();
    let mut held = None;
    for _ in 0..400 {
        first.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "cyclic-worker", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            if completed.len() < 3 {
                let outcome = Outcome::new(Status::Success, job.config["input"].clone());
                assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
                completed.push(claim.key);
            } else {
                assert!(held.replace(claim.key).is_none());
            }
        }
        if completed.len() == 3 && held.is_some() { break; }
    }
    assert_eq!(completed.len(), 3);
    let held = held.ok_or("unfinished loop iteration was not claimed")?;
    assert_ne!(held.run_id, completed[0].run_id);
    for _ in 0..4 { first.tick(pool).await?; }
    drop(first);
    lapse(pool).await?;
    assert_eq!(owner::restart(pool, PROJECT, held.run_id).await?, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "cyclic-second");
    let mut resumed = 0;
    for _ in 0..400 {
        second.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "cyclic-successor", 30_000).await? {
            assert_eq!(claim.key, held);
            let job: Job = serde_json::from_str(&claim.body)?;
            let outcome = Outcome::new(Status::Success, job.config["input"].clone());
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
            resumed += 1;
        }
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(resumed, 1);
    assert_eq!(status(pool, run).await?, "success");
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id=$1 AND parent_run=$2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(children, 2);
    for key in completed {
        let claims: i64 = sqlx::query_scalar("SELECT claim_no FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
            .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
            .fetch_one(pool).await?;
        assert_eq!(claims, 1);
    }
    Ok(())
}

#[tokio::test]
async fn restart_preserves_completed_iterations_inside_loop() -> Test {
    use scarlett_flow::engine::{Outcome, Status};
    use scarlett_runtime::flow::{steps::{Job, results}, store::steps};

    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = r#"version: scarlett/v1
steps:
  - id: loop
    repeat:
      initial: '[1, 2]'
      max_iterations: 2
      until: 'index >= 2'
      output: result
      for_each:
        items: input
        max_items: 2
        concurrency: 2
        step: model
        config: {prompt: item, input: '${{ item }}'}
  - id: done
    finish: {result: result}
"#;
    let run = owner::start_yaml(pool, PROJECT, "loop-restart", source, json!({})).await?;
    let mut first = Fleet::new(pool, "loop-first");
    let mut held = None;
    let mut completed = Vec::new();
    for _ in 0..400 {
        first.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "loop-worker", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            if completed.len() < 3 {
                let outcome = Outcome::new(Status::Success, job.config["input"].clone());
                assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
                completed.push(claim.key);
            } else {
                held = Some(claim.key);
            }
        }
        if completed.len() == 3 && held.is_some() { break; }
    }
    assert_eq!(completed.len(), 3);
    let held = held.ok_or("unfinished iteration was not claimed")?;
    assert_ne!(held.run_id, completed[0].run_id);
    for _ in 0..4 { first.tick(pool).await?; }
    drop(first);
    lapse(pool).await?;
    assert_eq!(owner::restart(pool, PROJECT, held.run_id).await?, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "loop-second");
    let mut resumed = 0;
    for _ in 0..400 {
        second.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "loop-successor", 30_000).await? {
            assert_eq!(claim.key, held);
            let job: Job = serde_json::from_str(&claim.body)?;
            let outcome = Outcome::new(Status::Success, job.config["input"].clone());
            assert!(steps::complete(pool, &claim, &results::finish(claim.key, outcome)?).await?);
            resumed += 1;
        }
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(resumed, 1);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!([1, 2]));
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id=$1 AND parent_run=$2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(children, 2);
    for key in completed {
        let claims: i64 = sqlx::query_scalar("SELECT claim_no FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
            .bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
            .fetch_one(pool).await?;
        assert_eq!(claims, 1);
    }
    Ok(())
}

#[tokio::test]
async fn restarted_run_can_suspend_and_resume() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", SUSPEND_AFTER_RESTART, json!({"params": {"text": "hi"}})).await?;
    let mut first = Fleet::new(pool, "o1");
    let (held, before) = first.hold_until(pool, "prompt").await?;
    assert!(before.is_empty());
    drop(first);
    lapse(pool).await?;
    let verdict = owner::restart(pool, PROJECT, run).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "o2");
    assert_eq!(second.drive(pool, run).await?, ["prompt"]);
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "gate");
    let verdict = owner::resume(pool, PROJECT, live[0].key, json!({"ok": true})).await?;
    assert_eq!(verdict, owner::Resumed::Accepted);
    assert_eq!(second.drive(pool, run).await?, ["improve"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node": "improve", "saw": {"ok": true}}));
    Ok(())
}

#[tokio::test]
async fn restart_of_a_nested_child_finishes_the_parent() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", NESTED, json!({"params": {"n": 2}})).await?;
    let mut first = Fleet::new(pool, "o1");
    let (held, before) = first.hold_until(pool, "step3").await?;
    assert_eq!(before, ["step1", "step2"]);
    drop(first);
    lapse(pool).await?;
    let child = held.run_id;
    assert_ne!(child, run);
    let verdict = owner::restart(pool, PROJECT, child).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "o2");
    assert_eq!(second.drive(pool, run).await?, ["step3", "step4"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(status(pool, child).await?, "success");
    Ok(())
}
