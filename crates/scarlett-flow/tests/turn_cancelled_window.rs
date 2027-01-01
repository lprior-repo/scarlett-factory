use scarlett_flow::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Fanout, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::{EdgeId, FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut plan = Node::new("plan");
    plan.join = Join::Any;
    plan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut work = Node::new("work");
    work.join = Join::Any;
    work.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: None,
        max_parallel: 1,
        fail_fast: false,
    });
    work.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let done = Node::new("done");
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![plan, work, done],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn route_choices(out: &Out, firing: FiringId) -> Result<Vec<Choice>, String> {
    out.commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve {
                firing: id, groups, ..
            } if *id == firing => Some(Ok(groups
                .iter()
                .map(|group| Choice {
                    group: group.group,
                    edge: group.candidates.first().map(|candidate| candidate.edge),
                    draw: None,
                    reason: None,
                    blocked: false,
                })
                .collect())),
            _ => None,
        })
        .unwrap_or_else(|| {
            Err(format!(
                "routing proposal missing for {firing:?}: {:?}",
                out.commands
            ))
        })
}

#[test]
fn cancel_running_fanout_resolves_parked_nodes_in_order() -> Result<(), String> {
    let (state, _) = apply_event(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["one", "two", "three"]}})),
            entry: None,
            execution: 0,
            max_executions: 32,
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
    let (state, admitted) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(admitted.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))));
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
            outcome: Outcome::new(Status::Success, json!(["one", "two", "three"])),
        },
    );
    let (state, expanded) = apply_event(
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
    assert!(expanded.records.iter().any(|record| matches!(record, Record::Expanded { node, copies, .. } if *node == NodeId::new(1) && copies.len() == 3)));
    let (state, started) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(started.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(2))
    ));
    let (state, cancelled) = apply_event(state, Event::Cancel(Target::Root));
    let controls = cancelled
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Control {
                firing,
                control: Control::Cancel,
            } => Some(*firing),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(controls, vec![FiringId::new(2)]);
    let resolves = cancelled
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Resolve { firing, .. } => Some(*firing),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(resolves, vec![FiringId::new(3), FiringId::new(4)]);
    assert!(!cancelled.commands.iter().any(|command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(3) || *firing == FiringId::new(4))));
    assert_eq!(
        state.result(NodeId::new(4)).map(|result| result.status),
        Some(Status::Cancelled)
    );
    assert_eq!(
        state.result(NodeId::new(5)).map(|result| result.status),
        Some(Status::Cancelled)
    );
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: route_choices(&cancelled, FiringId::new(3))?,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(4),
            attempt: 1,
            choices: route_choices(&cancelled, FiringId::new(4))?,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, running_finished) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
    );
    let (state, running_routed) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: route_choices(&running_finished, FiringId::new(2))?,
        },
    );
    let (state, done_routed) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(5),
            attempt: 1,
            choices: vec![],
        },
    );
    assert!(
        done_routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Release(_)))
    );
    assert!(
        done_routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Finish { .. }))
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.held().next().is_none());
    assert!(
        !running_routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    Ok(())
}

#[test]
fn empty_fanout_input_expands_to_no_copies() -> Result<(), String> {
    let (state, _) = apply_event(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"params": {"items": []}})),
            entry: None,
            execution: 0,
            max_executions: 32,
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
            outcome: Outcome::new(Status::Success, json!([])),
        },
    );
    let (_, expanded) = apply_event(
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
    assert!(expanded.records.iter().any(
        |record| matches!(record, Record::Expanded { node, copies, .. } if *node == NodeId::new(1) && copies.is_empty())
    ));
    Ok(())
}

#[test]
fn duplicate_cancelled_parked_route_is_closed_after_finish() -> Result<(), String> {
    let (state, _) = apply_event(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["one", "two", "three"]}})),
            entry: None,
            execution: 0,
            max_executions: 32,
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
            outcome: Outcome::new(Status::Success, json!(["one", "two", "three"])),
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
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, cancelled) = apply_event(state, Event::Cancel(Target::Root));
    let first_route = Event::Routed {
        firing: FiringId::new(3),
        attempt: 1,
        choices: route_choices(&cancelled, FiringId::new(3))?,
    };
    let (state, first) = apply_event(state, first_route);
    assert!(first.commands.is_empty());
    assert!(!state.finished());
    let route = Event::Routed {
        firing: FiringId::new(3),
        attempt: 1,
        choices: route_choices(&cancelled, FiringId::new(3))?,
    };
    let (state, duplicate) = apply_event(state, route);
    assert!(!state.finished());
    assert_eq!(duplicate.commands, Vec::new());
    assert_eq!(
        duplicate.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(3),
                attempt: 1,
                choices: route_choices(&cancelled, FiringId::new(3))?,
            }),
            Record::Error(ErrorKind::UnknownDecision)
        ]
    );
    Ok(())
}
