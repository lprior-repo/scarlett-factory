use scarlett_flow::{
    check,
    engine::{apply, start, Admission, Command, ErrorKind, Event, Out, Record, RunStatus},
    graph::{Edge, Graph, Group, Join, Node, NodeId, Scope},
    ids::{EdgeId, FiringId},
};
use serde_json::json;
use std::rc::Rc;

#[test]
fn mutually_exclusive_inputs_use_any_join() -> Result<(), String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    let mut joined = Node::new("joined");
    joined.join = Join::Any;
    let mut left = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    left.when = Some("input.left".to_owned());
    let right = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, joined],
        edges: vec![left, right],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };

    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    Ok(())
}

#[test]
fn mutually_exclusive_inputs_reject_all_join() {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    let joined = Node::new("joined");
    let mut left = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    left.when = Some("input.left".to_owned());
    let right = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, joined],
        edges: vec![left, right],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };

    let error = check(graph).expect_err("mutually exclusive inputs must reject an all join");
    assert_eq!(
        format!("graph rejected: {error:?}"),
        "graph rejected: [Issue { code: \"ImpossibleJoin\", node: Some(NodeId(1)) }]"
    );
}

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut dependent = Node::new("dependent");
    dependent.condition = Some("input.value / params.divisor > 1".to_owned());
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, dependent],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    assert!(graph.nodes[1].groups.is_empty());
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(state: scarlett_flow::State, event: Event) -> (scarlett_flow::State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn route_condition_evaluation_error_finishes_failed_after_empty_response() -> Result<(), String> {
    let (mut state, out) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"params":{"divisor":0}})),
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
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(|c| matches!(c, Command::Start { firing, node, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))));
    (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"value":4}),
            ),
        },
    );
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    state = next;
    assert!(out.records.iter().any(|r| matches!(r, Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == FiringId::new(1))));
    assert!(out
        .records
        .iter()
        .any(|r| matches!(r, Record::Error(ErrorKind::Evaluation))));
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, attempt: 1, .. } if *firing == FiringId::new(2)
    )));
    let (next, _) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![],
        },
    );
    state = next;
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.finished());
    Ok(())
}

#[test]
fn edge_when_evaluation_error_keeps_fallback_and_independent_group() -> Result<(), String> {
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2)]),
    ];
    let mut fallback = Node::new("fallback");
    fallback.join = Join::Any;
    let sibling = Node::new("sibling");
    let mut rejected = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    rejected.when = Some("input.value / params.divisor > 1".to_owned());
    let valid = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    let independent = Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(2));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, fallback, sibling],
        edges: vec![rejected, valid, independent],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    let (mut state, out) = apply_event(
        start(check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?),
        Event::Started {
            context: Rc::new(json!({"params":{"divisor":0},"input":{"value":4}})),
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
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))));
    (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"value":4}),
            ),
        },
    );
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Error(ErrorKind::Evaluation)))
            .count(),
        1
    );
    let resolve = out.commands.iter().find_map(|command| match command {
        Command::Resolve { groups, .. } => Some(groups),
        _ => None,
    });
    let Some(groups) = resolve else {
        return Err("finished turn emitted no Resolve".to_owned());
    };
    assert_eq!(groups.len(), 2);
    assert_eq!(
        groups[0]
            .candidates
            .iter()
            .map(|candidate| candidate.edge)
            .collect::<Vec<_>>(),
        vec![EdgeId::new(1)]
    );
    assert_eq!(
        groups[1]
            .candidates
            .iter()
            .map(|candidate| candidate.edge)
            .collect::<Vec<_>>(),
        vec![EdgeId::new(2)]
    );
    let (_state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                scarlett_flow::engine::Choice {
                    group: 0,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                scarlett_flow::engine::Choice {
                    group: 1,
                    edge: Some(EdgeId::new(2)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
    );
    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(1))));
    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(2))));
    Ok(())
}

#[test]
fn first_match_stops_before_later_division_by_zero_predicate() -> Result<(), String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    let chosen = Node::new("chosen");
    let rejected = Node::new("rejected");
    let mut valid = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    valid.when = Some("input.value > 1".to_owned());
    let mut hazardous = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    hazardous.when = Some("input.value / params.divisor > 1".to_owned());
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, chosen, rejected],
        edges: vec![valid, hazardous],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    let (mut state, out) = apply_event(
        start(check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?),
        Event::Started {
            context: Rc::new(json!({"params":{"divisor":0},"input":{"value":4}})),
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
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))));
    (state, _) = apply_event(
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
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"value":4}),
            ),
        },
    );
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let _state = next;
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::Evaluation))));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == FiringId::new(1) && token.edge == EdgeId::new(0))));
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(2))));
    Ok(())
}
