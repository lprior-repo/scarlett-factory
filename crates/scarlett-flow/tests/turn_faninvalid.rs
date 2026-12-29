use scarlett_flow::{
    check,
    engine::{Admission, Command, ErrorKind, Event, Out, Record, RunStatus, apply, start},
    graph::{Edge, Fanout, Graph, Group, Join, Node},
    ids::{EdgeId, FiringId, NodeId},
};
use serde_json::{Value, json};

fn graph(items: &str) -> Graph {
    let mut fan = Node::new("fan");
    fan.join = Join::Any;
    fan.fanout = Some(Fanout {
        items: items.to_owned(),
        until: Some(NodeId::new(1)),
        max_parallel: 1,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    Graph {
        nodes: vec![fan, Node::new("leaf")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn expand_error(items: &str, value: Value, kind: ErrorKind) {
    let checked = check(graph(items));
    assert!(checked.is_ok());
    let Some(checked) = checked.ok() else {
        return;
    };
    let initial = start(checked);
    let initial_nodes = initial.live().graph().nodes.len();
    let initial_edges = initial.live().graph().edges.len();
    let initial_counters = initial.live().counters();
    let (state, out) = apply(
        initial,
        Event::Started {
            context: json!({"params":{"items": value}}),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(state.finished());
    assert_eq!(
        out.records
            .iter()
            .filter(|r| matches!(
                r,
                Record::Emitted { to, token }
                    if *to == NodeId::new(0) && token.from == FiringId::new(0)
            ))
            .count(),
        1
    );
    assert_eq!(
        out.records
            .iter()
            .filter(|r| matches!(r, Record::Expanded { .. }))
            .count(),
        0
    );
    assert_eq!(
        out.commands
            .iter()
            .filter(|c| matches!(c, Command::Start { .. }))
            .count(),
        0
    );
    assert!(
        out.records
            .iter()
            .any(|r| matches!(r, Record::Error(e) if *e == kind))
    );
    assert!(out.commands.iter().any(|c| matches!(
        c,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert_eq!(state.errors(), &[kind]);
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(state.live().graph().nodes.len(), initial_nodes);
    assert_eq!(state.live().graph().edges.len(), initial_edges);
    assert_eq!(state.live().counters(), initial_counters);
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Emitted { token, .. } if token.from != FiringId::new(0)))
            .count(),
        0
    );
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Admit {
                    firing: Some(_),
                    ..
                }
            ))
            .count(),
        0
    );
}

#[test]
fn non_list_fanout_finishes_with_expansion_error_without_starting_or_cloning() {
    expand_error("params.items", json!(7), ErrorKind::Expansion);
}

#[test]
fn invalid_fanout_expression_finishes_with_evaluation_error_without_starting_or_cloning() {
    expand_error("params.items / 0", json!([1, 2]), ErrorKind::Evaluation);
}

#[test]
fn empty_fan_parallel_branch_does_not_block_shared_all_join() {
    let mut fan = Node::new("fan");
    fan.join = Join::Any;
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 2,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut unaffected = Node::new("unaffected");
    unaffected.join = Join::Any;
    unaffected.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let mut downstream = Node::new("downstream");
    downstream.join = Join::All;
    downstream.groups = vec![Group::first(vec![EdgeId::new(3)])];

    let mut fan_end = Node::new("fan-end");
    fan_end.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let graph = Graph {
        nodes: vec![fan, unaffected, downstream, fan_end, Node::new("finish")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(3)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(3), NodeId::new(2)),
            Edge::new(EdgeId::new(3), NodeId::new(2), NodeId::new(4)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(4)),
    };
    let checked = check(graph);
    assert!(checked.is_ok());
    let Some(checked) = checked.ok() else {
        return;
    };
    let (state, _) = apply(
        start(checked),
        Event::Started {
            context: json!({"params": {"items": []}}),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (mut state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
    );
    let admissions: Vec<FiringId> = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .collect();
    assert_eq!(admissions, vec![FiringId::new(1), FiringId::new(2)]);
    let unaffected = FiringId::new(2);
    let fan = FiringId::new(1);
    let (mut state, fan_out) = apply(
        state,
        Event::Admitted {
            firing: Some(fan),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(fan_out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == fan && *node == NodeId::new(0))));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: fan,
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: fan,
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!(null),
            ),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: fan,
            attempt: 1,
            choices: vec![],
        },
        Out::default(),
    );
    let fan_end = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .expect("empty fan must admit its exit join");
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(fan_end),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == fan_end && *node == NodeId::new(3))));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: fan_end,
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: fan_end,
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!(null),
            ),
        },
        Out::default(),
    );
    let (mut state, _) = apply(
        state,
        Event::Routed {
            firing: fan_end,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: Some(unaffected),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == unaffected && *node == NodeId::new(1))));
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: unaffected,
            attempt: 1,
        },
        Out::default(),
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: unaffected,
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!(null),
            ),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: unaffected,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let downstream = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .unwrap();
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(downstream),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == downstream && *node == NodeId::new(2))));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: downstream,
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: downstream,
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!(null),
            ),
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: downstream,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(3)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
}
