use scarlett_flow::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::*;
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn restart_graph() -> Graph {
    let mut first = Node::new("first");
    first.join = Join::Any;
    let mut second = Node::new("second");
    second.join = Join::Any;
    let mut restart = Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(0));
    restart.restart = true;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("root"), first, second],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            restart,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn has_old_target_start(out: &Out) -> bool {
    out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start {
                node,
                ..
            } if *node == NodeId::new(0)
        )
    })
}

#[test]
fn restart_carries_after_running_sibling_drains() -> Result<(), String> {
    let checked = check(restart_graph())
        .map_err(|issues| format!("checker rejected restart graph: {issues:?}"))?;
    let state = scarlett_flow::start(checked);
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"run": 11})),
            entry: None,
            execution: 0,
            max_executions: 2,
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
    let (state, root) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(root.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start {
                firing,
                node,
                generation: 0,
                ..
            } if *firing == FiringId::new(1) && *node == NodeId::new(0)
        )
    }));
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
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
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
        },
    );
    let (state, first) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(first.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start {
                firing,
                node,
                generation: 0,
                ..
            } if *firing == FiringId::new(2) && *node == NodeId::new(1)
        )
    }));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, second) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(second.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start {
                firing,
                node,
                generation: 0,
                ..
            } if *firing == FiringId::new(3) && *node == NodeId::new(2)
        )
    }));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(3),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"restart": true})),
        },
    );
    let (state, restart) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert_eq!(
        restart
            .commands
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    Command::Control {
                        firing,
                        control: Control::Cancel,
                    } if *firing == FiringId::new(3)
                )
            })
            .count(),
        1
    );
    assert!(!has_old_target_start(&routed));
    assert!(!has_old_target_start(&restart));
    assert!(!restart.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: Some(_),
                attempt: 1
            }
        )
    }));
    assert!(
        !restart
            .commands
            .iter()
            .any(|command| { matches!(command, Command::Finish { .. }) })
    );

    let (_, late) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"late": true})),
        },
    );
    assert!(!has_old_target_start(&late));
    assert!(late.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Success,
                restart: Some(node),
                ..
            } if *node == NodeId::new(0)
        )
    }));
    assert!(!late.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Cancelled,
                ..
            }
        )
    }));
    Ok(())
}

#[test]
fn fresh_execution_starts_restart_target_at_generation_zero_with_join_bypass() -> Result<(), String>
{
    let checked = check(restart_graph())
        .map_err(|issues| format!("checker rejected restart graph: {issues:?}"))?;
    let state = scarlett_flow::start(checked);
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"run": 99, "fresh": true})),
            entry: Some(NodeId::new(0)),
            execution: 7,
            max_executions: 2,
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
    let (_, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start {
                node,
                generation: 0,
                inputs,
                ..
            } if *node == NodeId::new(0)
                && inputs.len() == 1
                && inputs[0].from == FiringId::new(0)
                && inputs[0].generation == 0
        )
    }));
    Ok(())
}
