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
