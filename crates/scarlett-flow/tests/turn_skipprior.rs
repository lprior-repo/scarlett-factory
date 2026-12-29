use scarlett_flow::ids::FiringId;
use scarlett_flow::{check, engine::*, graph::*};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("gate")];
    graph.entries = vec![NodeId::new(0)];
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn started() -> Result<(State, Out), String> {
    Ok(apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request": "x"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    ))
}

#[test]
fn invalid_run_attempt_then_skip_fails_without_starting_workers() -> Result<(), String> {
    let (state, out) = started()?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 1,
            decision: Admission::Skip(Outcome::new(Status::Success, json!("skipped"))),
        },
        out,
    );
    assert!(
        out.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::UnknownDecision)) })
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Skip(Outcome::new(Status::Success, json!("skipped"))),
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(
        state.errors(),
        &[ErrorKind::UnknownDecision, ErrorKind::DecisionMismatch]
    );
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::DecisionMismatch)))
    );
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Finish {
            status: RunStatus::Failed,
            never_ran,
            ..
        } if never_ran == &vec![NodeId::new(0)])
    }));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(!out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Success,
                ..
            }
        )
    }));
    Ok(())
}

#[test]
fn valid_attempt_skip_still_succeeds() -> Result<(), String> {
    let (state, out) = started()?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Skip(Outcome::new(Status::Skipped, json!("skipped"))),
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.errors().is_empty());
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    Ok(())
}
