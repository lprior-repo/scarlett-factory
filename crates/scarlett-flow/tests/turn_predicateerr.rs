use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut predicate = Node::new("predicate");
    predicate.condition = Some("input.value / params.divisor > 1".to_owned());
    predicate.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut terminal = Node::new("failure-route");
    terminal.condition = Some("failure()".to_owned());
    check(Graph {
        nodes: vec![source, predicate, terminal],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn runtime_predicate_error_records_failure_and_routes_without_starting_attempt()
-> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, out) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"divisor": 0}})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, attempt: 1, .. }
            if *firing == FiringId::new(1) && *node == NodeId::new(0)
    )));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 4})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(firing), .. } if *firing == FiringId::new(2)
    )));
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Failure)
    );
    assert!(state.errors().contains(&ErrorKind::Evaluation));
    assert!(
        out.records
            .iter()
            .any(|record| record == &Record::Error(ErrorKind::Evaluation))
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, attempt: 1, groups, .. }
            if *firing == FiringId::new(2)
                && groups.iter().any(|group| {
                    group.candidates.iter().any(|candidate| candidate.edge == EdgeId::new(1))
                })
    )));
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, .. } if *firing == FiringId::new(2)
    )));
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(firing), attempt: 1 } if *firing == FiringId::new(3)
    )));
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, attempt: 1, .. }
            if *firing == FiringId::new(3) && *node == NodeId::new(2)
    )));
    assert!(state.result(NodeId::new(2)).is_none());
    Ok(())
}

#[test]
fn empty_context_records_predicate_evaluation_failure() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 4})),
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Failure)
    );
    assert!(state.errors().contains(&ErrorKind::Evaluation));
    Ok(())
}

