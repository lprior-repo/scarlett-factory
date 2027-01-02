use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use serde_json::json;
use std::rc::Rc;

fn diamond() -> Graph {
    let mut source = Node::new("source");
    let mut left = Node::new("left");
    left.cancel_group = Some("left-arm".to_owned());
    left.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut right = Node::new("right");
    right.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut join = Node::new("join");
    join.groups = vec![Group::first(vec![EdgeId::new(4)])];
    source.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut left_edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    left_edge.when = Some("true".to_owned());
    let mut right_edge = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    right_edge.when = Some("true".to_owned());
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, left, right, join, Node::new("sink")],
        edges: vec![
            left_edge,
            right_edge,
            Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(4), NodeId::new(3), NodeId::new(4)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(4)),
    }
}

fn quorum_diamond() -> Graph {
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2)]),
    ];
    let mut left = Node::new("left");
    left.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut right = Node::new("right");
    right.groups = vec![Group::first(vec![EdgeId::new(4)])];
    let mut join = Node::new("join");
    join.join = Join::Quorum(2);
    join.groups = vec![Group::first(vec![EdgeId::new(5)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, left, right, join, Node::new("sink")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(4), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(5), NodeId::new(3), NodeId::new(4)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(4)),
    }
}
fn run_choices(
    state: State,
    firing: FiringId,
    payload: serde_json::Value,
    choices: Vec<Choice>,
) -> (State, Out) {
    let state = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    )
    .0;
    let state = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, payload),
        },
        Out::default(),
    )
    .0;
    apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices,
        },
        Out::default(),
    )
}

fn choice(group: u32, edge: u32) -> Choice {
    Choice {
        group,
        edge: Some(EdgeId::new(edge)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn admit(state: State, firing: FiringId) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
}

fn run(state: State, firing: FiringId, payload: serde_json::Value) -> (State, Out) {
    let state = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    )
    .0;
    let state = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, payload),
        },
        Out::default(),
    )
    .0;
    let choices = match firing.get() {
        1 => vec![
            Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            },
            Choice {
                group: 1,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            },
        ],
        2 => vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(2)),
            draw: None,
            reason: None,
            blocked: false,
        }],
        3 => vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(3)),
            draw: None,
            reason: None,
            blocked: false,
        }],
        4 => vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(4)),
            draw: None,
            reason: None,
            blocked: false,
        }],
        _ => Vec::new(),
    };
    apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices,
        },
        Out::default(),
    )
}

fn start() -> Result<State, String> {
    let checked = check(diamond())
        .map_err(|issues| format!("diamond graph rejected by checker: {issues:?}"))?;
    let state = scarlett_flow::engine::start(checked);
    let state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run":"diamond", "input":{"left":true,"right":true}})),
            entry: None,
            execution: 1,
            max_executions: 32,
        },
        Out::default(),
    )
    .0;
    Ok(apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0)
}

fn complete(order: [FiringId; 2]) -> Result<(State, Vec<(EdgeId, Rc<serde_json::Value>)>), String> {
    let mut state = start()?;
    state = admit(state, FiringId::new(1)).0;
    let (state_after, source_out) = run(state, FiringId::new(1), json!({"source":true}));
    let branch_admits: Vec<FiringId> = source_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(branch_admits, vec![FiringId::new(2), FiringId::new(3)]);
    state = state_after;
    let mut payloads = Vec::new();
    for firing in order {
        let (admitted, branch_admit_out) = admit(state, firing);
        let branch_inputs = branch_admit_out
            .commands
            .iter()
            .find_map(|command| match command {
                Command::Start {
                    firing: id, inputs, ..
                } if *id == firing => Some(inputs),
                _ => None,
            })
            .ok_or_else(|| "branch start command missing".to_owned())?;
        assert_eq!(branch_inputs.len(), 1);
        assert_eq!(&*branch_inputs[0].payload, &json!({"source":true}));
        let branch_output = json!({"branch": firing.get()});
        state = admitted;
        let (next, out) = run(state, firing, branch_output);
        if firing == order[0] {
            assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4))));
        } else {
            assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4))));
        }
        let emitted_payload = out
            .records
            .into_iter()
            .find_map(|record| match record {
                Record::Emitted { to, token } if to == NodeId::new(3) => Some(token.payload),
                _ => None,
            })
            .ok_or_else(|| "branch token missing".to_owned())?;
        assert_eq!(&*emitted_payload, &json!({"branch": firing.get()}));
        state = next;
        payloads.push((
            if firing == FiringId::new(2) {
                EdgeId::new(2)
            } else {
                EdgeId::new(3)
            },
            emitted_payload,
        ));
    }
    let (state, join_admit_out) = admit(state, FiringId::new(4));
    let join_start_inputs = join_admit_out
        .commands
        .into_iter()
        .find_map(|command| match command {
            Command::Start { firing, inputs, .. } if firing == FiringId::new(4) => Some(inputs),
            _ => None,
        })
        .ok_or_else(|| "join start command missing".to_owned())?;
    let joined_edges = join_start_inputs
        .iter()
        .map(|token| token.edge)
        .collect::<Vec<_>>();
    let joined_payloads = join_start_inputs
        .into_iter()
        .map(|token| (token.edge, token.payload))
        .collect::<Vec<_>>();
    assert_eq!(joined_edges, vec![EdgeId::new(2), EdgeId::new(3)]);
    assert_eq!(
        joined_payloads,
        vec![
            (EdgeId::new(2), Rc::new(json!({"branch": 2}))),
            (EdgeId::new(3), Rc::new(json!({"branch": 3}))),
        ]
    );
    let (state, join_out) = run(state, FiringId::new(4), json!({"joined":true}));
    assert_eq!(join_out.records.iter().filter(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(4) && &*token.payload == &json!({"joined":true}))).count(), 1);
    assert!(join_out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(5))));
    let state = admit(state, FiringId::new(5)).0;
    let (state, sink_out) = run(state, FiringId::new(5), json!({"sink":true}));
    assert_eq!(
        sink_out
            .records
            .iter()
            .filter(|record| matches!(record, Record::Emitted { .. }))
            .count(),
        0
    );
    assert!(state.finished());
    Ok((state, joined_payloads))
}

#[test]
fn all_join_diamond_left_then_right_fires_once_with_join_payload() -> Result<(), String> {
    let (_, payloads) = complete([FiringId::new(2), FiringId::new(3)])?;
    assert_eq!(
        payloads,
        vec![
            (EdgeId::new(2), Rc::new(json!({"branch": 2}))),
            (EdgeId::new(3), Rc::new(json!({"branch": 3}))),
        ]
    );
    Ok(())
}

#[test]
fn all_join_diamond_right_then_left_fires_once_with_join_payload() -> Result<(), String> {
    let (_, payloads) = complete([FiringId::new(3), FiringId::new(2)])?;
    assert_eq!(
        payloads,
        vec![
            (EdgeId::new(2), Rc::new(json!({"branch": 2}))),
            (EdgeId::new(3), Rc::new(json!({"branch": 3}))),
        ]
    );
    Ok(())
}

#[test]
fn att3_diamond_admits_join_exactly_once() -> Result<(), String> {
    let (_, payloads) = complete([FiringId::new(2), FiringId::new(3)])?;
    assert_eq!(payloads.len(), 2);
    Ok(())
}

#[test]
fn quorum_join_ignores_third_edge_after_firing() -> Result<(), String> {
    let checked =
        check(quorum_diamond()).map_err(|issues| format!("quorum diamond rejected: {issues:?}"))?;
    let state = scarlett_flow::engine::start(checked);
    let state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run":"quorum"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    )
    .0;
    let state = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;
    let state = admit(state, FiringId::new(1)).0;
    let (state, source_out) = run_choices(
        state,
        FiringId::new(1),
        json!({"source":true}),
        vec![choice(0, 0), choice(1, 1), choice(2, 2)],
    );
    let branch_ids = source_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(branch_ids, vec![FiringId::new(2), FiringId::new(3)]);
    let (state, left_out) = run_choices(
        admit(state, FiringId::new(2)).0,
        FiringId::new(2),
        json!({"branch":2}),
        vec![choice(0, 3)],
    );
    assert_eq!(
        left_out
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4)))
            .count(),
        1
    );
    let (state, right_out) = run_choices(
        admit(state, FiringId::new(3)).0,
        FiringId::new(3),
        json!({"branch":3}),
        vec![choice(0, 4)],
    );
    assert_eq!(
        right_out
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Admit { .. }))
            .count(),
        0
    );
    let (state, join_out) = run_choices(
        admit(state, FiringId::new(4)).0,
        FiringId::new(4),
        json!({"joined":true}),
        vec![choice(0, 5)],
    );
    assert_eq!(
        join_out
            .records
            .iter()
            .filter(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(4) && &*token.payload == &json!({"joined":true})))
            .count(),
        1
    );
    let sink = join_out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "missing sink firing".to_owned())?;
    let (state, out) = run_choices(admit(state, sink).0, sink, json!({"sink":true}), Vec::new());
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Emitted { .. }))
            .count(),
        0
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}
