use scarlett_runtime::flow::owner::{self, Resumed, Restarted};
use serde_json::json;

use super::mastra_support::{Fleet, PROJECT, Test, budget, lapse, result, status};

const ONE_SUSPENDS: &str = r#"nodes:
  start:
    step: noop
    parallel: [normal, asker]
  normal:
    step: model
    config: {prompt: normal, input: done}
  asker:
    step: ask
    config: {question: approval}
"#;

const NO_SUSPEND: &str = r#"nodes:
  start:
    step: noop
    parallel: [one, two]
  one:
    step: model
    config: {prompt: one, input: ten}
    next: merge
  two:
    step: model
    config: {prompt: two, input: twenty}
    next: merge
  merge:
    step: noop
    join: all
    config: {one: '${{ nodes.one.output }}', two: '${{ nodes.two.output }}'}
"#;

const TWICE: &str = r#"nodes:
  first:
    step: ask
    config: {question: first}
    next: second
  second:
    step: ask
    config: {question: second}
    next: combine
  combine:
    step: model
    config: {prompt: combine, input: '${{ nodes.first.output }}-${{ nodes.second.output }}'}
"#;

const CONSECUTIVE: &str = r#"nodes:
  fork_a:
    step: noop
    parallel: [step1, step2]
  step1:
    step: model
    config: {prompt: one, input: 'processed-${{ params.input }}'}
    next: join_a
  step2:
    step: model
    config: {prompt: two, input: 'transformed-${{ params.input }}'}
    next: join_a
  join_a:
    step: noop
    join: all
    config: {step1: '${{ nodes.step1.output }}', step2: '${{ nodes.step2.output }}'}
    next: fork_b
  fork_b:
    step: noop
    parallel: [step3, step4]
  step3:
    step: model
    config: {prompt: three, input: '${{ nodes.join_a.output }}'}
    next: join_b
  step4:
    step: model
    config: {prompt: four, input: '${{ nodes.join_a.output }}'}
    next: join_b
  join_b:
    step: noop
    join: all
    config: {step3: '${{ nodes.step3.output }}', step4: '${{ nodes.step4.output }}'}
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

const RESTARTED_TWICE: &str = r#"nodes:
  prompt:
    step: model
    config: {prompt: ask, input: '${{ params.text }}'}
    next: gate1
  gate1:
    step: ask
    config: {question: first}
    next: improve
  improve:
    step: model
    config: {prompt: improve, input: '${{ nodes.gate1.output }}'}
    next: gate2
  gate2:
    step: ask
    config: {question: second}
    next: last
  last:
    step: model
    config: {prompt: last, input: '${{ nodes.gate2.output }}'}
"#;

#[tokio::test]
async fn parallel_sibling_completes_while_one_branch_stays_suspended() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ONE_SUSPENDS, json!({})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    assert_eq!(fleet.drive(pool, run).await?, ["normal"]);
    assert_eq!(status(pool, run).await?, "running");
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "asker");
    assert_eq!(live[0].payload, json!({"question": "approval"}));
    Ok(())
}

#[tokio::test]
async fn parallel_branches_without_suspension_complete_with_both_outputs() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", NO_SUSPEND, json!({})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    let mut ran = fleet.drive(pool, run).await?;
    ran.sort();
    assert_eq!(ran, ["one", "two"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(
        result(pool, run).await?,
        json!({"one": {"node": "one", "saw": "ten"}, "two": {"node": "two", "saw": "twenty"}})
    );
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn run_suspends_again_after_resume_and_releases_after_completion() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", TWICE, json!({})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    assert!(fleet.drive(pool, run).await?.is_empty());
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "first");

    assert_eq!(owner::resume(pool, PROJECT, live[0].key, json!("one")).await?, Resumed::Accepted);
    assert!(fleet.drive(pool, run).await?.is_empty());
    assert_eq!(status(pool, run).await?, "running");
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "second");

    assert_eq!(owner::resume(pool, PROJECT, live[0].key, json!("two")).await?, Resumed::Accepted);
    assert_eq!(fleet.drive(pool, run).await?, ["combine"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(
        result(pool, run).await?,
        json!({"node": "combine", "saw": "one-two"})
    );
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    assert_eq!(
        owner::resume_only(pool, PROJECT, run, json!(1)).await?,
        Resumed::Ended("success".into())
    );
    Ok(())
}

#[tokio::test]
async fn consecutive_parallel_groups_pass_merged_outputs_forward() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CONSECUTIVE, json!({"params": {"input": "test"}})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    let ran = fleet.drive(pool, run).await?;
    assert_eq!(ran.len(), 4);
    assert_eq!(status(pool, run).await?, "success");
    let merged = json!({
        "step1": {"node": "step1", "saw": "processed-test"},
        "step2": {"node": "step2", "saw": "transformed-test"}
    });
    assert_eq!(
        result(pool, run).await?,
        json!({
            "step3": {"node": "step3", "saw": merged},
            "step4": {"node": "step4", "saw": merged}
        })
    );
    Ok(())
}

#[tokio::test]
async fn restarted_nested_run_keeps_finished_steps_and_computes_final_outputs() -> Test {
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
    let verdict = owner::restart(pool, PROJECT, child).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "o2");
    assert_eq!(second.drive(pool, run).await?, ["step3", "step4"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(status(pool, child).await?, "success");
    assert_eq!(
        result(pool, run).await?,
        json!({"node": "step4", "saw": {"run_id": child.to_string(), "status": "success", "result": {"node": "step3", "saw": {"node": "step2", "saw": null}}}})
    );
    Ok(())
}

#[tokio::test]
async fn restarted_run_suspends_twice_and_resumes_each_time() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", RESTARTED_TWICE, json!({"params": {"text": "hi"}})).await?;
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
    assert_eq!(live[0].node, "gate1");
    assert_eq!(owner::resume(pool, PROJECT, live[0].key, json!("a")).await?, Resumed::Accepted);
    assert_eq!(second.drive(pool, run).await?, ["improve"]);
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "gate2");
    assert_eq!(owner::resume(pool, PROJECT, live[0].key, json!("b")).await?, Resumed::Accepted);
    assert_eq!(second.drive(pool, run).await?, ["last"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node": "last", "saw": "b"}));
    Ok(())
}

const NESTED_INPUT: &str = r#"nodes:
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
            config: {prompt: two, input: '${{ input }}'}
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
async fn restarted_nested_child_receives_the_parent_step_output() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", NESTED_INPUT, json!({"params": {"n": 2}})).await?;
    let mut first = Fleet::new(pool, "o1");
    let (held, before) = first.hold_until(pool, "step3").await?;
    assert_eq!(before, ["step1", "step2"]);
    drop(first);
    lapse(pool).await?;
    let child = held.run_id;
    let verdict = owner::restart(pool, PROJECT, child).await?;
    assert_eq!(verdict, Restarted::Resumed { requeued: vec![held], failed: vec![] });
    let mut second = Fleet::new(pool, "o2");
    assert_eq!(second.drive(pool, run).await?, ["step3", "step4"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(status(pool, child).await?, "success");
    assert_eq!(
        result(pool, run).await?,
        json!({"node": "step4", "saw": {"run_id": child.to_string(), "status": "success", "result": {"node": "step3", "saw": {"node": "step2", "saw": {"node": "step1", "saw": 2}}}}})
    );
    Ok(())
}


#[tokio::test]
async fn install_check_names_absent_rejection_tables() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    assert_eq!(owner::missing_tables(pool).await?, Vec::<String>::new());
    sqlx::query("DROP TABLE flow.rejection_overflow, flow.rejection").execute(pool).await?;
    assert_eq!(owner::missing_tables(pool).await?, ["rejection", "rejection_overflow"]);
    owner::install(pool).await?;
    assert_eq!(owner::missing_tables(pool).await?, Vec::<String>::new());
    Ok(())
}
