use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use serde_json::json;
use std::rc::Rc;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn choice(group: u32, edge: Option<EdgeId>) -> Choice {
    Choice {
        group,
        edge,
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn step(state: State, out: Out, firing: u32, payload: serde_json::Value) -> (State, Out) {
    let id = FiringId::new(firing);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(id),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: id,
            attempt: 1,
        },
        out,
    );
    apply(
        state,
        Event::Finished {
            firing: id,
            attempt: 1,
            outcome: Outcome::new(Status::Success, payload),
        },
        out,
    )
}

#[test]
fn unmet_all_join_finishes_original_status_and_lists_never_ran_in_dense_order() -> Result<(), String>
{
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut left = Node::new("left");
    left.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut right = Node::new("right");
    right.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut join = Node::new("join");
    join.join = Join::All;
    join.groups = vec![Group::first(vec![EdgeId::new(4)])];
    let tail = Node::new("tail");

    let mut graph = Graph::default();
    graph.nodes = vec![source, left, right, join, tail];
    graph.edges = vec![
        edge(0, 0, 1),
        edge(1, 0, 2),
        edge(2, 1, 3),
        edge(3, 2, 3),
        edge(4, 3, 4),
    ];
    graph.edges[1].when = Some("input.take_right".to_owned());
    graph.entries = vec![NodeId::new(0)];

    let checked = check(graph).map_err(|issues| format!("join fixture rejected: {issues:?}"))?;
    let mut state = start(checked);
    let mut out = Out::default();

    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    (state, out) = step(state, out, 1, json!("source"));
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice(0, Some(EdgeId::new(0))), choice(1, None)],
        },
        out,
    );
    assert!(!out.commands.contains(&Command::Finish {
        status: RunStatus::Success,
        restart: None,
        never_ran: Vec::new(),
    }));
    assert!(!state.finished());

    (state, out) = step(state, out, 2, json!("left"));
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![choice(0, Some(EdgeId::new(2)))],
        },
        out,
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(
        out.commands.last(),
        Some(&Command::Finish {
            status: RunStatus::Success,
            restart: None,
            never_ran: vec![NodeId::new(2), NodeId::new(3), NodeId::new(4)],
        })
    );
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    assert_eq!(state.errors(), &[]);
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Success)
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Success)
    );
    assert_eq!(
        state.result(NodeId::new(2)).map(|result| result.status),
        None
    );
    assert_eq!(state.result(NodeId::new(3)), None);
    assert_eq!(state.result(NodeId::new(4)), None);
    Ok(())
}


#[test]
fn omitted_join_branch_does_not_block_completion() -> Result<(), String> {
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut left = Node::new("left");
    left.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut right = Node::new("right");
    right.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut join = Node::new("join");
    join.join = Join::All;
    let tail = Node::new("tail");

    let mut graph = Graph::default();
    graph.nodes = vec![source, left, right, join, tail];
    graph.edges = vec![
        edge(0, 0, 1),
        edge(1, 0, 2),
        edge(2, 1, 3),
        edge(3, 2, 3),
    ];
    graph.edges[1].when = Some("input.take_right".to_owned());
    graph.entries = vec![NodeId::new(0)];

    let checked = check(graph).map_err(|issues| format!("join fixture rejected: {issues:?}"))?;
    let mut state = start(checked);
    let mut out = Out::default();
    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    (state, out) = step(state, out, 1, json!("source"));
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice(0, Some(EdgeId::new(0))), choice(1, None)],
        },
        out,
    );
    (state, out) = step(state, out, 2, json!("left"));
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![choice(0, Some(EdgeId::new(2)))],
        },
        out,
    );

    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(state.result(NodeId::new(3)), None);
    assert_eq!(
        out.commands.last(),
        Some(&Command::Finish {
            status: RunStatus::Success,
            restart: None,
            never_ran: vec![NodeId::new(2), NodeId::new(3), NodeId::new(4)],
        })
    );
    Ok(())
}
