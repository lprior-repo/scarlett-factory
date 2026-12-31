use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

#[test]
fn group_kill_successful_victim_preserves_root_success_until_sibling_routes() -> Result<(), String>
{
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("root"), Node::new("victim"), Node::new("sibling")];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].cancel_group = Some("victim".to_owned());
    graph.nodes[2].cancel_group = Some("sibling".to_owned());
    graph.entries = vec![NodeId::new(0)];

    let checked = check(graph).map_err(|_| "sibling graph must be checked".to_owned())?;
    let mut state = start(checked);
    let mut out = Out::default();
    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"group-status"})),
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
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root":true})),
        },
        out,
    );
    (state, out) = apply(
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
        out,
    );
    for id in [FiringId::new(2), FiringId::new(3)] {
        (state, out) = apply(
            state,
            Event::Admitted {
                firing: Some(id),
                attempt: 1,
                decision: Admission::Admit,
            },
            out,
        );
        (state, out) = apply(
            state,
            Event::StepStarted {
                firing: id,
                attempt: 1,
            },
            out,
        );
    }

    (state, out) = apply(state, Event::Kill(Target::Group("victim".to_owned())), out);
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(2),
            control: Control::Kill
        }]
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());

    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"victim":"completed-after-kill"})),
        },
        out,
    );
    assert!(out.commands.iter().all(
        |command| !matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(2))
    ));
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| (&result.status, &*result.output)),
        Some((&Status::Success, &json!({"victim":"completed-after-kill"})))
    );

    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling":true})),
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| &*result.output),
        Some(&json!({"victim":"completed-after-kill"}))
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Resolve { .. }))
    );
    Ok(())
}

#[test]
fn killed_group_waiting_join_rejects_late_token_and_finishes_sibling() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![
        Node::new("root"),
        Node::new("victim"),
        Node::new("sibling"),
        Node::new("join"),
    ];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(3)),
        Edge::new(EdgeId::new(3), NodeId::new(2), NodeId::new(3)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(3)])];
    graph.nodes[1].cancel_group = Some("victim".to_owned());
    graph.nodes[2].cancel_group = Some("sibling".to_owned());
    graph.nodes[3].join = Join::All;
    graph.entries = vec![NodeId::new(0)];
    let checked = check(graph).map_err(|_| "join graph must be checked".to_owned())?;
    let mut state = start(checked);
    let mut out = Out::default();
    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"killed-join"})),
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
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("root")),
        },
        out,
    );
    (state, out) = apply(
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
        out,
    );
    for id in [FiringId::new(2), FiringId::new(3)] {
        (state, out) = apply(
            state,
            Event::Admitted {
                firing: Some(id),
                attempt: 1,
                decision: Admission::Admit,
            },
            out,
        );
        (state, out) = apply(
            state,
            Event::StepStarted {
                firing: id,
                attempt: 1,
            },
            out,
        );
    }
    (state, out) = apply(state, Event::Kill(Target::Group("victim".to_owned())), out);
    assert!(out.commands.iter().any(|command| matches!(command, Command::Control { firing, control: Control::Kill } if *firing == FiringId::new(2))));
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("sibling")),
        },
        Out::default(),
    );
    assert_eq!(
        state.result(NodeId::new(2)).map(|result| result.status),
        Some(Status::Success)
    );
    let stale = Event::Routed {
        firing: FiringId::new(2),
        attempt: 1,
        choices: vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(2)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    };
    let (state, stale_out) = apply(state, stale, Out::default());
    assert_eq!(stale_out.records.len(), 2);
    assert!(matches!(
        stale_out.records.first(),
        Some(Record::Host(Event::Routed {
            firing,
            attempt,
            choices,
        })) if *firing == FiringId::new(2)
            && *attempt == 1
            && choices == &vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }]
    ));
    assert_eq!(
        stale_out.records.get(1),
        Some(&Record::Error(ErrorKind::UnknownDecision))
    );
    assert!(
        stale_out
            .records
            .iter()
            .all(|record| !matches!(record, Record::Emitted { .. }))
    );
    assert!(
        stale_out
            .commands
            .iter()
            .all(|command| !matches!(command, Command::Admit { .. } | Command::Start { .. }))
    );
    assert_eq!(state.errors(), &[ErrorKind::UnknownDecision]);
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!state.finished());
    assert_ne!(state.status(), RunStatus::Cancelled);
    Ok(())
}


#[test]
fn killed_group_late_failure_does_not_route_or_fail_running_sibling() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("root"), Node::new("victim"), Node::new("sibling")];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].cancel_group = Some("victim".to_owned());
    graph.nodes[2].cancel_group = Some("sibling".to_owned());
    graph.entries = vec![NodeId::new(0)];

    let checked = check(graph).map_err(|_| "sibling graph must be checked".to_owned())?;
    let mut state = start(checked);
    let mut out = Out::default();
    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"group-status-late-failure"})),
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
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("root")),
        },
        out,
    );
    (state, out) = apply(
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
        out,
    );
    for id in [FiringId::new(2), FiringId::new(3)] {
        (state, out) = apply(
            state,
            Event::Admitted {
                firing: Some(id),
                attempt: 1,
                decision: Admission::Admit,
            },
            out,
        );
        (state, out) = apply(
            state,
            Event::StepStarted {
                firing: id,
                attempt: 1,
            },
            out,
        );
    }

    (state, out) = apply(state, Event::Kill(Target::Group("victim".to_owned())), out);
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Control { firing, control: Control::Kill } if *firing == FiringId::new(2))
    ));
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"victim":"late-failure"})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().all(
        |command| !matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(2))
    ));
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| (&result.status, &*result.output)),
        Some((&Status::Failure, &json!({"victim":"late-failure"})))
    );

    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling":true})),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert_eq!(
        state
            .result(NodeId::new(2))
            .map(|result| result.status),
        Some(Status::Success)
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Resolve { .. }))
    );
    Ok(())
}
