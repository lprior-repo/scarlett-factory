use scarlett_flow::{check, engine::*, graph::*, ids::*};
use serde_json::json;
use std::rc::Rc;

fn graph(nodes: Vec<Node>, entries: Vec<NodeId>) -> Result<CheckedGraph, String> {
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries,
        finish: None,
    })
    .map_err(|issues| format!("graph check failed: {issues:?}"))
}

fn start_event() -> Event {
    Event::Started {
        context: Rc::new(json!({"request":"startup"})),
        entry: None,
        execution: 0,
        max_executions: 32,
    }
}

#[test]
fn startup_admits_run_and_emits_forced_entry_in_order() -> Result<(), String> {
    let checked = graph(vec![Node::new("entry")], vec![NodeId::new(0)])?;
    let (state, out) = apply(start(checked), start_event(), Out::default());
    assert_eq!(out.records, vec![Record::Host(start_event())]);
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
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            }),
            Record::Emitted {
                to: NodeId::new(0),
                token: Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(json!(null)),
                },
            },
        ]
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    );
    assert_eq!(state.errors(), &[]);
    Ok(())
}

#[test]
fn startup_forced_entries_preserve_graph_order_and_payloads() -> Result<(), String> {
    let checked = graph(
        vec![Node::new("first"), Node::new("second")],
        vec![NodeId::new(0), NodeId::new(1)],
    )?;
    let (state, _) = apply(start(checked), start_event(), Out::default());
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            }),
            Record::Emitted {
                to: NodeId::new(0),
                token: Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(json!(null)),
                },
            },
            Record::Emitted {
                to: NodeId::new(1),
                token: Token {
                    edge: EdgeId::new(u32::MAX - 1),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(json!(null)),
                },
            },
        ]
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(1)),
                attempt: 1,
            },
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1,
            },
        ]
    );
    Ok(())
}

#[test]
fn root_cancel_keeps_waiting_run_admission_pending() -> Result<(), String> {
    let checked = graph(vec![Node::new("entry")], vec![NodeId::new(0)])?;
    let (state, started) = apply(start(checked), start_event(), Out::default());
    assert_eq!(
        started.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, cancelled) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
    assert!(cancelled.commands.is_empty());
    assert!(
        cancelled
            .records
            .iter()
            .all(|record| { !matches!(record, Record::Emitted { .. } | Record::Error(_)) })
    );

    let (state, admitted) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(admitted.commands.iter().any(|command| {
        matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == FiringId::new(1))
    }));
    assert!(
        !admitted
            .commands
            .iter()
            .any(|command| { matches!(command, Command::Start { .. } | Command::Finish { .. }) })
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(routed.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Cancelled,
                ..
            }
        )
    }));
    assert!(state.finished());
    Ok(())
}

#[test]
fn root_kill_finishes_waiting_run_admission_once() -> Result<(), String> {
    let checked = graph(vec![Node::new("entry")], vec![NodeId::new(0)])?;
    let (state, started) = apply(start(checked), start_event(), Out::default());
    assert_eq!(
        started.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, killed) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert_eq!(
        killed
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );

    let (state, late) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        late.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::AfterFinish)) })
    );
    assert!(
        !late
            .commands
            .iter()
            .any(|command| matches!(command, Command::Finish { .. }))
    );
    assert!(
        !late
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(state.finished());
    Ok(())
}
#[test]
fn startup_entry_keeps_shared_scope_until_step_finishes() -> Result<(), String> {
    let mut node = Node::new("scoped");
    node.scope = ScopeId::new(0);
    let checked = graph(vec![node], vec![NodeId::new(0)])?;
    let (state, _) = apply(start(checked), start_event(), Out::default());
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(out.commands.len(), 2);
    assert!(matches!(out.commands[0], Command::Acquire(scope) if scope == ScopeId::new(0)));
    assert!(matches!(out.commands[1], Command::Start { .. }));
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(0)), Out::default());
    assert!(out.commands.is_empty());
    assert!(!state.finished());
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    assert!(!state.finished());
    let outcome = Outcome::new(Status::Success, json!("done"));
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome {
                status: outcome.status,
                output: Rc::clone(&outcome.output),
                class: outcome.class,
                kv: outcome.kv,
                message: outcome.message,
                metrics: outcome.metrics,
                original: outcome.original,
                splice: None,
            },
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(1),
            attempt: 1,
            groups: Vec::new(),
            restart_allowed: true
        }]
    );
    assert!(!state.finished());
    let result = state.result_outcome(NodeId::new(0)).ok_or("missing outcome")?;
    assert_eq!(result.status, Status::Success);
    assert_eq!(&*result.output, &json!("done"));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Success,
                restart: None,
                never_ran: Vec::new()
            }
        ]
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    let result = state.result_outcome(NodeId::new(0)).ok_or("missing outcome")?;
    assert_eq!(result.status, Status::Success);
    assert_eq!(&*result.output, &json!("done"));
    Ok(())
}
