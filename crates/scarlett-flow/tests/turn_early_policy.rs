use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*};
use serde_json::json;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("entry")],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn started() -> Result<(State, Out), String> {
    Ok(apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"case": "early-policy"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    ))
}

#[test]
fn root_cancel_during_run_admission_stays_live_until_admission_resolves() -> Result<(), String> {
    let (state, started) = started()?;
    assert_eq!(
        started.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (state, cancelled) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
    assert!(
        cancelled
            .commands
            .iter()
            .all(|command| { !matches!(command, Command::Finish { .. } | Command::Start { .. }) })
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
    assert!(admitted.records.iter().any(|record| {
        matches!(
            record,
            Record::Host(Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            })
        )
    }));
    assert!(admitted.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve {
                firing,
                attempt: 1,
                ..
            } if *firing == scarlett_flow::ids::FiringId::new(1)
        )
    }));
    assert!(
        !admitted
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
    assert_eq!(
        state
            .result(NodeId::new(0))
            .map(|result| (result.status, result.attempts)),
        Some((Status::Cancelled, 1))
    );

    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: scarlett_flow::ids::FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(routed.records.iter().any(|record| {
        matches!(
            record,
            Record::Host(Event::Routed {
                firing,
                attempt: 1,
                choices,
            }) if *firing == scarlett_flow::ids::FiringId::new(1) && choices.is_empty()
        )
    }));
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert_eq!(
        routed
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn root_cancel_during_run_admission_skip_success_finishes_cancelled() -> Result<(), String> {
    let (state, _) = started()?;
    let (state, cancelled) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(
        !cancelled
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Skip(Outcome::new(
                Status::Success,
                json!({"skipped": true}),
            )),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            never_ran,
            ..
        } if never_ran == &vec![NodeId::new(0)]
    )));
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert_eq!(state.result(NodeId::new(0)), None);
    assert_eq!(state.completions().count(), 0);
    Ok(())
}

#[test]
fn root_cancel_during_run_admission_block_finishes_cancelled_and_logs_error() -> Result<(), String>
{
    let (state, _) = started()?;
    let (state, cancelled) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(
        !cancelled
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Block("capacity".to_owned()),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            never_ran,
            ..
        } if never_ran == &vec![NodeId::new(0)]
    )));
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::AdmissionBlocked)))
    );
    assert!(
        state
            .errors()
            .iter()
            .any(|error| *error == ErrorKind::AdmissionBlocked)
    );
    assert_eq!(state.result(NodeId::new(0)), None);
    assert_eq!(state.completions().count(), 0);
    Ok(())
}

#[test]
fn root_kill_during_run_admission_finishes_once_and_late_admission_is_after_finish()
-> Result<(), String> {
    let (state, started) = started()?;
    assert_eq!(
        started.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (state, killed) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert_eq!(
        killed
            .commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Cancelled,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(
        !killed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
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
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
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
    Ok(())
}
