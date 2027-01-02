use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn retry_graph(condition: &str) -> scarlett_flow::CheckedGraph {
    let mut node = Node::new("step");
    node.condition = Some(condition.to_owned());
    node.retry.attempts = 2;
    node.retry.initial_ms = 10;
    node.retry.factor = 2;
    node.retry.max_ms = 20;
    check(Graph {
        nodes: vec![node],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
        ..Graph::default()
    })
    .expect("retry graph")
}

fn step(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn after_first_failure(condition: &str, version: u32) -> (State, Out) {
    let rules = Rules::from_version(RulesVersion(version)).expect("supported");
    let firing = FiringId::new(1);
    let (state, _) = step(
        start(retry_graph(condition)),
        Event::started(rules, Rc::new(json!({})), None, 1, 1),
    );
    let (state, _) = step(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, _) = step(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = step(state, Event::StepStarted { firing, attempt: 1 });
    let (state, _) = step(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({})),
        },
    );
    step(state, Event::Elapsed { firing, attempt: 1 })
}

fn admits_second_attempt(out: &Out) -> bool {
    out.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(firing), attempt: 2 } if *firing == FiringId::new(1))
    })
}

#[test]
fn a_retry_under_version_three_reevaluates_the_condition_and_skips() {
    let (state, out) = after_first_failure("attempt == 1", 3);
    assert!(!admits_second_attempt(&out));
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Skipped)
    );
}

#[test]
fn a_retry_under_version_four_keeps_the_first_condition_result() {
    let (state, out) = after_first_failure("attempt == 1", 4);
    assert!(admits_second_attempt(&out));
    assert!(state.errors().is_empty());
}

#[test]
fn a_retry_under_version_four_does_not_fail_on_a_condition_that_errors_only_later() {
    let (state, out) = after_first_failure("attempt / (attempt - 2) >= -1", 4);
    assert!(admits_second_attempt(&out));
    assert!(state.errors().is_empty());
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        None
    );
}
