use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn restart_graph() -> Graph {
    let mut first = Node::new("restart");
    first.join = Join::Any;
    let mut second = Node::new("sibling");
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

fn command_firing(out: &Out, node: NodeId) -> Result<FiringId, String> {
    out.commands
        .iter()
        .find_map(|command| match command {
            Command::Start {
                firing,
                node: target,
                ..
            } if *target == node => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("missing start for {node:?}: {:?}", out.commands))
}

#[test]
fn root_kill_before_running_sibling_finishes_suppresses_restart() -> Result<(), String> {
    let checked =
        check(restart_graph()).map_err(|issues| format!("checker rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"run": "restart-root-kill"})),
            entry: None,
            execution: 0,
            max_executions: 2,
        },
    );
    let (state, admitted_root) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let root = admitted_root
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("missing root admission: {:?}", admitted_root.commands))?;
    let (state, root_started) = apply_event(
        state,
        Event::Admitted {
            firing: Some(root),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(root_started.commands.iter().any(|command| {
        matches!(command, Command::Start { firing, node, .. } if *firing == root && *node == NodeId::new(0))
    }));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: root,
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: root,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing: root,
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
    let mut admitted = routed.commands.iter().filter_map(|command| match command {
        Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } => Some(*firing),
        _ => None,
    });
    let restart = admitted
        .next()
        .ok_or_else(|| "missing restart admission".to_owned())?;
    let sibling = admitted
        .next()
        .ok_or_else(|| "missing sibling admission".to_owned())?;
    let (state, restart_out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(restart),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert_eq!(command_firing(&restart_out, NodeId::new(1))?, restart);
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: restart,
            attempt: 1,
        },
    );
    let (state, sibling_out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(sibling),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert_eq!(command_firing(&sibling_out, NodeId::new(2))?, sibling);
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: sibling,
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: restart,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"restart": true})),
        },
    );
    let (state, restart_route) = apply_event(
        state,
        Event::Routed {
            firing: restart,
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
        restart_route
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == sibling))
            .count(),
        1
    );
    assert!(!restart_route.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                restart: Some(_),
                ..
            }
        )
    }));

    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Control { firing, control: Control::Kill } if *firing == sibling))
            .count(),
        1
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    let (state, repeated) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        repeated
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Control { firing, control: Control::Kill } if *firing == sibling))
            .count(),
        1
    );
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing: sibling,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling": "completed-after-kill"})),
        },
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert_eq!(
        state
            .result(NodeId::new(2))
            .map(|result| &*result.output),
        Some(&json!({"sibling": "completed-after-kill"}))
    );
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Cancelled,
                    restart: None,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(
        finished
            .commands
            .iter()
            .any(|command| matches!(command, Command::Release(_)))
    );
    assert!(!finished.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve { .. }
                | Command::Admit { .. }
                | Command::Start { .. }
                | Command::Finish {
                    restart: Some(_),
                    ..
                }
        )
    }));
    assert!(
        !finished
            .records
            .iter()
            .any(|record| { matches!(record, Record::Emitted { .. } | Record::Applied { .. }) })
    );
    Ok(())
}
