use scarlett_flow::check::check;
use scarlett_flow::engine::{
    apply, start, Admission, Command, Control, Event, Out, Outcome, Record, Status,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn graph(body_tolerates_failure: bool) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut outer = Node::new("outer");
    outer.join = Join::Any;
    outer.fanout = Some(Fanout {
        items: "${{ params.outer }}".to_owned(),
        until: Some(NodeId::new(4)),
        max_parallel: 1,
        fail_fast: true,
    });
    outer.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut inner = Node::new("inner");
    inner.join = Join::Any;
    inner.fanout = Some(Fanout {
        items: "${{ params.inner }}".to_owned(),
        until: Some(NodeId::new(3)),
        max_parallel: 2,
        fail_fast: false,
    });
    inner.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let mut body = Node::new("body");
    body.join = Join::Any;
    body.tolerates_failure = body_tolerates_failure;
    body.groups = vec![Group::first(vec![EdgeId::new(2)])];

    let mut inner_exit = Node::new("inner_exit");
    inner_exit.join = Join::Any;
    inner_exit.groups = vec![Group::first(vec![EdgeId::new(3)])];

    let mut outer_exit = Node::new("outer_exit");
    outer_exit.join = Join::Any;
    outer_exit.groups = vec![Group::first(vec![EdgeId::new(4)])];

    let finish = Node::new("finish");
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![outer, inner, body, inner_exit, outer_exit, finish],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(4)),
            Edge::new(EdgeId::new(4), NodeId::new(4), NodeId::new(5)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(5)),
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn proposed_edge(out: &Out) -> Result<EdgeId, String> {
    out.commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { groups, .. } => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .map(|candidate| candidate.edge)
                .next(),
            _ => None,
        })
        .ok_or_else(|| "resolve command must propose an edge".to_owned())
}

fn admitted(
    state: scarlett_flow::engine::State,
    firing: Option<FiringId>,
) -> (scarlett_flow::engine::State, Out) {
    apply(
        state,
        Event::Admitted {
            firing,
            attempt: if firing.is_some() { 1 } else { 0 },
            decision: Admission::Admit,
        },
        Out::default(),
    )
}

fn finish(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    status: Status,
) -> (scarlett_flow::engine::State, Out) {
    let state = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    )
    .0;
    apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(status, json!({"firing": firing.get()})),
        },
        Out::default(),
    )
}

fn nested_body_fixtures(
    body_tolerates_failure: bool,
) -> Result<(scarlett_flow::engine::State, Vec<FiringId>, Vec<FiringId>), String> {
    let state = start(graph(body_tolerates_failure)?);
    let (state, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"outer": ["a", "b"], "inner": ["x", "y"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, out) = admitted(state, None);
    let outer = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id), ..
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "outer admission missing".to_owned())?;
    let (expanded, expanded_ok, outer_items_ok) = {
        let (copies, outer_items) = out
            .records
            .iter()
            .find_map(|record| match record {
                Record::Expanded {
                    node,
                    copies,
                    items,
                    ..
                } if *node == NodeId::new(0) => Some((copies, items)),
                _ => None,
            })
            .ok_or_else(|| "outer expansion missing".to_owned())?;
        let owned: Vec<Vec<NodeId>> = copies
            .iter()
            .map(|copy| copy.iter().copied().collect())
            .collect();
        (
            owned,
            copies.len() == 2 && copies[0] != copies[1] && copies[0][0] != copies[1][0],
            **outer_items == json!(["a", "b"]),
        )
    };
    assert!(expanded_ok);
    assert!(outer_items_ok);
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(outer),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, finished_outer) = finish(state, outer, Status::Success);
    let (mut state, mut routed) = apply(
        state,
        Event::Routed {
            firing: outer,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(proposed_edge(&finished_outer)?),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let (inner_expansion, inner_items) = routed
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, items, .. } => Some((copies, items)),
            _ => None,
        })
        .ok_or_else(|| "inner expansion missing".to_owned())?;
    assert_eq!(&**inner_items, &json!(["x", "y"]));
    assert_eq!(inner_expansion.len(), 2);
    assert_ne!(inner_expansion[0], inner_expansion[1]);
    assert_ne!(inner_expansion[0][0], inner_expansion[1][0]);
    assert!(inner_expansion.iter().all(|copy| {
        copy.iter()
            .all(|node| expanded.iter().all(|outer| !outer.contains(node)))
    }));
    let mut inners = routed
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id), ..
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    if inners.len() != 2 {
        return Err(format!(
            "expected two inner admissions: {:?}",
            routed.commands
        ));
    }
    for id in inners.iter().copied() {
        (state, routed) = admitted(state, Some(id));
    }
    let mut bodies = Vec::new();
    for id in inners.drain(..) {
        let (next, inner_out) = finish(state, id, Status::Success);
        state = next;
        let (next, body_out) = apply(
            state,
            Event::Routed {
                firing: id,
                attempt: 1,
                choices: vec![scarlett_flow::engine::Choice {
                    group: 0,
                    edge: Some(proposed_edge(&inner_out)?),
                    draw: None,
                    reason: None,
                    blocked: false,
                }],
            },
            Out::default(),
        );
        state = next;
        let body = body_out
            .commands
            .iter()
            .find_map(|command| match command {
                Command::Admit {
                    firing: Some(id), ..
                } => Some(*id),
                _ => None,
            })
            .ok_or_else(|| "body admission missing".to_owned())?;
        bodies.push(body);
    }
    for id in bodies.iter().copied() {
        (state, routed) = admitted(state, Some(id));
    }
    Ok((
        state,
        bodies,
        routed
            .commands
            .iter()
            .filter_map(|command| match command {
                Command::Admit {
                    firing: Some(id), ..
                } => Some(*id),
                _ => None,
            })
            .collect(),
    ))
}

#[test]
fn untolerated_nested_failure_fail_fast_once_cancels_running_sibling() -> Result<(), String> {
    let (state, bodies, _) = nested_body_fixtures(false)?;
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: bodies[0],
            attempt: 1,
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Finished {
            firing: bodies[0],
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"failed": true})),
        },
        Out::default(),
    );
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::FailFast(node) if *node == NodeId::new(0)))
            .count(),
        1
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == bodies[1])));
    assert!(!out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Admit { .. })));
    Ok(())
}

#[test]
fn tolerated_nested_failure_does_not_fail_fast_or_cancel_sibling() -> Result<(), String> {
    let (state, bodies, _) = nested_body_fixtures(true)?;
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: bodies[0],
            attempt: 1,
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Finished {
            firing: bodies[0],
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"failed": true})),
        },
        Out::default(),
    );
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::FailFast(_))));
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == bodies[1])));
    Ok(())
}
