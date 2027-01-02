use crate::harness::{Reply, Script, TestResult, run};
use scarlett_flow::engine::{ErrorKind, RunStatus, Status};
use serde_json::json;

const FIX_LOOP: &str = r#"name: branch-loop
finish: done
nodes:
  work:
    step: noop
    join: any
    config: "${{ 'attempt-' + generation }}"
    budget: {max_firings: LIMIT}
    next: verify
  verify:
    run: ./verify.sh
    budget: {max_firings: LIMIT}
    select:
      - when: ${{ status == 'success' }}
        to: done
      - to: work
        back: true
  done: {step: noop}
"#;

fn fix_loop(limit: u32) -> String {
    FIX_LOOP.replace("LIMIT", &limit.to_string())
}

#[test]
fn verify_failure_loops_back_until_verification_passes() -> TestResult {
    let script = Script::new().node(
        "verify",
        vec![
            Reply::status(Status::Failure),
            Reply::status(Status::Failure),
            Reply::ok(json!("ok")),
        ],
    );
    let run = run(&fix_loop(5), &script)?;
    assert_eq!(
        run.order()?,
        ["work", "verify", "work", "verify", "work", "verify", "done"]
    );
    assert_eq!(run.run_status()?, RunStatus::Success);
    assert_eq!(run.output("work")?, json!("attempt-2"));
    Ok(())
}

#[test]
fn later_loop_iteration_receives_a_fresh_retry_budget() -> TestResult {
    let source = r#"name: retry-loop
finish: done
nodes:
  work:
    step: noop
    join: any
    budget: {max_firings: 5}
    retry: {attempts: 2, delay: 10ms, factor: 1}
    next: verify
  verify:
    run: ./verify.sh
    budget: {max_firings: 5}
    select:
      - when: ${{ status == 'success' }}
        to: done
      - to: work
        back: true
  done: {step: noop, config: {finished: true}}
"#;
    let script = Script::new()
        .node("work", vec![Reply::ok(json!(1)), Reply::ok(json!(2)), Reply::status(Status::Failure), Reply::ok(json!(3))])
        .node("verify", vec![Reply::status(Status::Failure), Reply::status(Status::Failure), Reply::ok(json!("complete"))]);
    let run = run(source, &script)?;
    assert_eq!(run.run_status()?, RunStatus::Success);
    assert_eq!(run.output("work")?, json!(3));
    assert_eq!(run.output("done")?, json!({"finished": true}));
    assert_eq!(run.last()?.starts, vec![("work".into(), 1), ("verify".into(), 1), ("work".into(), 1), ("verify".into(), 1), ("work".into(), 1), ("work".into(), 2), ("verify".into(), 1), ("done".into(), 1)]);
    Ok(())
}

#[test]
fn per_node_visit_limit_stops_a_stuck_cycle() -> TestResult {
    let script = Script::new().node("verify", vec![Reply::status(Status::Failure)]);
    let run = run(&fix_loop(3), &script)?;
    let work_visits = run.order()?.iter().filter(|name| **name == "work").count();
    assert_eq!(work_visits, 3);
    assert!(!run.ran("done")?);
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert_eq!(run.errors()?, [ErrorKind::Budget]);
    Ok(())
}

const RESTART: &str = r#"name: loop-restart
finish: done
nodes:
  start: {step: noop, next: plan}
  plan: {step: noop, config: "${{ 'plan' }}", budget: {max_firings: 8}, next: work}
  work:
    run: ./batch.sh
    budget: {max_firings: LIMIT}
    select:
      - when: ${{ output == 'more' }}
        to: plan
        restart: true
      - to: done
  done: {step: noop}
"#;

#[test]
fn restart_starts_a_fresh_execution_until_the_batch_is_done() -> TestResult {
    let script = Script::new().node(
        "work",
        vec![
            Reply::ok(json!("more")),
            Reply::ok(json!("more")),
            Reply::ok(json!("finished")),
        ],
    );
    let run = run(&RESTART.replace("LIMIT", "3"), &script)?;
    assert_eq!(run.executions.len(), 3);
    let names = |index: usize| -> Vec<&str> {
        run.executions[index]
            .starts
            .iter()
            .map(|(name, _)| name.as_str())
            .collect()
    };
    assert_eq!(names(0), ["start", "plan", "work"]);
    assert_eq!(names(1), ["plan", "work"]);
    assert_eq!(run.order()?, ["plan", "work", "done"]);
    assert_eq!(run.output("work")?, json!("finished"));
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn restart_keeps_visit_counts_so_limits_still_bound_the_loop() -> TestResult {
    let script = Script::new().node("work", vec![Reply::ok(json!("more"))]);
    let run = run(&RESTART.replace("LIMIT", "2"), &script)?;
    let total: usize = run
        .executions
        .iter()
        .map(|execution| {
            execution
                .starts
                .iter()
                .filter(|(name, _)| name == "work")
                .count()
        })
        .sum();
    assert_eq!(total, 2);
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert_eq!(run.errors()?, [ErrorKind::Budget]);
    assert!(!run.ran("done")?);
    Ok(())
}

#[test]
fn restart_clears_prior_node_results() -> TestResult {
    let script = Script::new().node(
        "work",
        vec![Reply::ok(json!("more")), Reply::ok(json!("finished"))],
    );
    let run = run(&RESTART.replace("LIMIT", "3"), &script)?;
    let first = &run.executions[0];
    let second = run.last()?;
    assert_eq!(
        first
            .state
            .result(run.node("done")?)
            .map(|result| result.status),
        None
    );
    assert_eq!(run.attempts_of("work")?, Some(1));
    assert!(second.state.result(run.node("plan")?).is_some());
    Ok(())
}

const GUARDED: &str = r#"name: restart-guard
finish: done
nodes:
  start: {step: noop, next: plan}
  plan: {step: noop, config: "${{ 'plan' }}", budget: {max_firings: 8}, next: work}
  work:
    run: ./batch.sh
    select:
      - when: ${{ status == 'success' || outcome.class == 'transient_infra' }}
        to: plan
        restart: true
"#;

#[test]
fn only_transient_infra_failures_cross_a_restart_edge() -> TestResult {
    let transient = Script::new().node(
        "work",
        vec![
            Reply::class(Status::Failure, "transient_infra"),
            Reply::status(Status::Success),
        ],
    );
    let src = format!("{GUARDED}  done: {{step: noop}}\n").replace(
        "        restart: true\n",
        "        restart: true\n      - when: ${{ status == 'success' }}\n        to: done\n",
    );
    let run = run(&src, &transient)?;
    assert_eq!(run.executions.len(), 2);
    let deterministic =
        Script::new().node("work", vec![Reply::class(Status::Failure, "deterministic")]);
    let run = crate::harness::run(&src, &deterministic)?;
    assert_eq!(run.executions.len(), 1);
    assert_eq!(run.run_status()?, RunStatus::Failed);
    Ok(())
}

const GOAL_GATE: &str = r#"name: goal-gate
finish: exit
nodes:
  plan: {step: noop, config: "${{ 'plan' }}", next: implement}
  implement: {step: noop, join: any, config: "${{ 'impl-' + generation }}", budget: {max_firings: 4}, next: verify}
  verify:
    run: ./verify.sh
    budget: {max_firings: 4}
    select:
      - when: ${{ status == 'success' || status == 'partial_success' }}
        to: exit
      - to: implement
        back: true
  exit: {step: noop}
"#;

#[test]
fn goal_gate_failure_jumps_to_the_retry_target_before_exit() -> TestResult {
    let script = Script::new().node(
        "verify",
        vec![
            Reply::status(Status::Failure),
            Reply::status(Status::PartialSuccess),
        ],
    );
    let run = run(GOAL_GATE, &script)?;
    assert_eq!(
        run.order()?,
        ["plan", "implement", "verify", "implement", "verify", "exit"]
    );
    assert_eq!(run.output("implement")?, json!("impl-1"));
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn unsatisfied_goal_gate_without_a_way_out_fails_the_run() -> TestResult {
    let script = Script::new().node("verify", vec![Reply::status(Status::Failure)]);
    let run = run(GOAL_GATE, &script)?;
    assert!(!run.ran("exit")?);
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert_eq!(run.errors()?, [ErrorKind::Budget]);
    Ok(())
}
