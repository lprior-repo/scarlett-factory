use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, Control, Event, Out, Outcome, Record, Status, Target, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut left = Node::new("left");
    left.join = Join::Any;
    left.fanout = Some(Fanout {
        items: "params.left".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 1,
        fail_fast: false,
    });
    left.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut right = Node::new("right");
    right.join = Join::Any;
    right.fanout = Some(Fanout {
        items: "params.right".to_owned(),
        until: Some(NodeId::new(3)),
        max_parallel: 2,
        fail_fast: false,
    });
    right.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let mut left_end = Node::new("left_end");
    left_end.join = Join::All;
    left_end.groups = vec![Group::first(vec![EdgeId::new(2)])];

    let mut right_end = Node::new("right_end");
    right_end.join = Join::All;
    right_end.groups = vec![Group::first(vec![EdgeId::new(3)])];

    let mut finish = Node::new("finish");
    finish.join = Join::All;

    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![left, right, left_end, right_end, finish],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(4)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(4)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(4)),
    })
    .map_err(|issues| format!("fixture graph rejected: {issues:?}"))
}

fn event(state: scarlett_flow::engine::State, input: Event) -> (scarlett_flow::engine::State, Out) {
    apply(state, input, Out::default())
}

fn admitted(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> (scarlett_flow::engine::State, Out) {
    event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
}

fn proposed_edge(out: &Out) -> Option<EdgeId> {
    proposed_edge_for(out, None)
}

fn proposed_edge_for(out: &Out, firing: Option<FiringId>) -> Option<EdgeId> {
    out.commands.iter().find_map(|command| match command {
        Command::Resolve {
            firing: actual,
            groups,
            ..
        } if firing.is_none() || firing == Some(*actual) => groups
            .iter()
            .flat_map(|group| group.candidates.iter())
            .map(|candidate| candidate.edge)
            .next(),
        _ => None,
    })
}

fn finish(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> (scarlett_flow::engine::State, Out) {
    let (state, _) = event(state, Event::StepStarted { firing, attempt: 1 });
    event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"firing": firing.get()})),
        },
    )
}

#[test]
fn independent_fan_bands_release_and_promote_only_their_own_window() -> Result<(), String> {
    let (state, _) = event(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"params": {"left": ["a", "b"], "right": ["x", "y", "z"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (mut state, root_out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let expansions = root_out
        .records
        .iter()
        .filter_map(|record| match record {
            Record::Expanded { node, copies, .. } => Some((
                *node,
                copies
                    .iter()
                    .map(|copy| copy.iter().copied().collect::<Vec<_>>())
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    let left_copies = expansions
        .iter()
        .find(|(node, _)| *node == NodeId::new(0))
        .map(|(_, copies)| copies.len())
        .ok_or_else(|| "left expansion missing".to_owned())?;
    let right_copies = expansions
        .iter()
        .find(|(node, _)| *node == NodeId::new(1))
        .map(|(_, copies)| copies.len())
        .ok_or_else(|| "right expansion missing".to_owned())?;
    assert_eq!(left_copies, 2);
    assert_eq!(right_copies, 3);

    let initial = root_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(initial.len(), 3);
    let left_initial = initial[..left_copies].to_vec();
    let right_initial = initial[left_copies..].to_vec();

    for firing in initial.iter().copied() {
        let (next, out) = admitted(state, firing);
        state = next;
        assert!(out.commands.iter().any(
            |command| matches!(command, Command::Start { firing: actual, .. } if *actual == firing)
        ));
    }
    let left = left_initial[0];
    let (held_state, held_out) = finish(state, left);
    assert!(held_out.commands.iter().any(
        |command| matches!(command, Command::Resolve { firing: actual, .. } if *actual == left)
    ));
    assert!(
        !held_out
            .commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Release(_)))
    );
    let (state, routed) = event(
        held_state,
        Event::Routed {
            firing: left,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: proposed_edge(&held_out),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert_eq!(
        routed
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Admit { .. }))
            .count(),
        1
    );
    let promoted = routed
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "left band did not promote".to_owned())?;
    assert!(!right_initial.contains(&promoted));
    let (promoted_state, promoted_out) = admitted(state, promoted);
    let promoted_node = promoted_out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start {
                firing: actual,
                node,
                ..
            } if *actual == promoted => Some(*node),
            _ => None,
        })
        .ok_or_else(|| "promoted left copy did not start".to_owned())?;
    let promoted_name = promoted_state
        .live()
        .graph()
        .nodes
        .get(promoted_node.as_usize())
        .map(|node| node.name.as_str())
        .ok_or_else(|| "promoted node missing".to_owned())?;
    assert_eq!(promoted_name, "left#1");
    assert!(
        !routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Release(_)))
    );
    Ok(())
}

#[test]
fn cancelling_left_band_keeps_right_band_promoting() -> Result<(), String> {
    let (state, _) = event(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"params": {"left": ["a", "b"], "right": ["x", "y", "z"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (mut state, root_out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let initial = root_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        initial,
        vec![FiringId::new(1), FiringId::new(2), FiringId::new(3)]
    );
    for firing in initial.iter().copied() {
        let (next, out) = admitted(state, firing);
        state = next;
        assert!(out.commands.iter().any(
            |command| matches!(command, Command::Start { firing: actual, .. } if *actual == firing)
        ));
    }
    let (state, cancelled) = event(state, Event::Cancel(Target::Fan(NodeId::new(0))));
    assert!(cancelled.commands.iter().any(
        |command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == FiringId::new(1))
    ));
    assert!(cancelled.commands.iter().any(
        |command| matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(4))
    ));
    assert!(!cancelled.commands.iter().any(|command| matches!(
        command,
        Command::Control { firing, .. } if *firing == FiringId::new(2) || *firing == FiringId::new(3)
    )));
    let left_waiting_edge = proposed_edge_for(&cancelled, Some(FiringId::new(4)))
        .ok_or_else(|| "cancelled left waiting copy did not route".to_owned())?;
    let (state, left_waiting_routed) = event(
        state,
        Event::Routed {
            firing: FiringId::new(4),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(left_waiting_edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(
        !left_waiting_routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Control { .. }))
    );
    let (state, _) = event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, finished) = event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
    );
    let left_edge = proposed_edge_for(&finished, Some(FiringId::new(1)))
        .ok_or_else(|| "cancelled left copy did not route".to_owned())?;
    let (state, left_routed) = event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(left_edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(
        !left_routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Control { .. }))
    );
    let (state, right_finished) = finish(state, FiringId::new(2));
    let right_edge = proposed_edge_for(&right_finished, Some(FiringId::new(2)))
        .ok_or_else(|| "right copy did not route".to_owned())?;
    let (state, promoted) = event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(right_edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let right_copy = promoted
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "right parked copy did not promote".to_owned())?;
    assert!(
        !promoted
            .commands
            .iter()
            .any(|command| matches!(command, Command::Control { .. }))
    );
    let (_, right_started) = admitted(state, right_copy);
    assert!(
        right_started.commands.iter().any(
            |command| matches!(command, Command::Start { firing, .. } if *firing == right_copy)
        )
    );
    Ok(())
}

#[test]
fn empty_left_band_leaves_right_band_admissible() -> Result<(), String> {
    let (state, _) = event(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"params": {"left": [], "right": ["x"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (state, root_out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let expansions = root_out
        .records
        .iter()
        .filter_map(|record| match record {
            Record::Expanded { node, copies, .. } => Some((*node, copies.len())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(expansions.iter().find(|(node, _)| *node == NodeId::new(0)).map(|(_, copies)| *copies), Some(0));
    assert_eq!(expansions.iter().find(|(node, _)| *node == NodeId::new(1)).map(|(_, copies)| *copies), Some(1));
    assert_eq!(
        root_out
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Admit { firing: Some(_), .. }))
            .count(),
        2
    );
    let admitted_ids: Vec<FiringId> = root_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .collect();
    let mut nodes = Vec::new();
    let mut state = state;
    for firing in admitted_ids {
        let (next, out) = admitted(state, firing);
        state = next;
        for command in &out.commands {
            if let Command::Start { node, .. } = command {
                nodes.push(*node);
            }
        }
    }
    assert_eq!(nodes.len(), 2, "{nodes:?}");
    assert!(nodes.contains(&NodeId::new(2)), "left_end must be admitted: {nodes:?}");
    let copy = nodes
        .iter()
        .find(|node| **node != NodeId::new(2))
        .copied()
        .ok_or("no right copy admitted")?;
    assert!(copy.as_usize() >= 5, "right copy must be a new node: {copy:?}");
    Ok(())
}
