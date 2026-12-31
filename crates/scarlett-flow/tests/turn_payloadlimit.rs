use scarlett_flow::{
    CheckedGraph, check,
    engine::*,
    graph::*,
    ids::{FiringId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

const PAYLOAD_LIMIT: usize = 256 * 1024;

fn event_size(event: &Event) -> Result<usize, String> {
    serde_json::to_vec(event)
        .map(|bytes| bytes.len())
        .map_err(|error| error.to_string())
}

fn event_with_size(size: usize) -> Result<Event, String> {
    let mut low = 0usize;
    let mut high = size;
    while low < high {
        let length = low + (high - low).div_ceil(2);
        let event = started(json!("x".repeat(length)));
        if event_size(&event)? <= size {
            low = length;
        } else {
            high = length - 1;
        }
    }
    let event = started(json!("x".repeat(low)));
    if event_size(&event)? != size {
        return Err("unable to construct exact event size".to_string());
    }
    Ok(event)
}

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.nodes[0].scope = ScopeId::new(0);
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn started(context: serde_json::Value) -> Event {
    Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 1,
        max_executions: 32,
    }
}
fn rejected_payload() -> Event {
    Event::RejectedPayload
}
fn deep_started() -> Event {
    let mut context = json!(null);
    for _ in 0..=64 {
        context = json!([context]);
    }
    started(context)
}

#[test]
fn host_payload_at_256_kib_is_admitted() -> Result<(), String> {
    let event = event_with_size(PAYLOAD_LIMIT)?;
    let graph = checked_graph()?;
    let event_for_apply = match &event {
        Event::Started {
            context,
            entry,
            execution,
            max_executions,
        } => Event::Started {
            context: Rc::clone(context),
            entry: *entry,
            execution: *execution,
            max_executions: *max_executions,
        },
        _ => return Err("expected started event".to_string()),
    };
    let (_, out) = apply(start(graph), event_for_apply, Out::default());
    assert_eq!(out.records, vec![Record::Host(event)]);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    Ok(())
}

#[test]
fn oversized_payload_is_rejected_with_marker_and_typed_error() -> Result<(), String> {
    let event = event_with_size(PAYLOAD_LIMIT + 1)?;
    let graph = checked_graph()?;
    let (state, out) = apply(start(graph), event, Out::default());
    assert_eq!(
        out.records,
        vec![
            Record::Host(rejected_payload()),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}

#[test]
fn deep_payload_is_rejected_with_marker_and_typed_error() -> Result<(), String> {
    let graph = checked_graph()?;
    let (state, out) = apply(start(graph), deep_started(), Out::default());
    assert_eq!(
        out.records,
        vec![
            Record::Host(rejected_payload()),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}

#[test]
fn valid_started_after_rejection_runs_but_finishes_failed() -> Result<(), String> {
    let graph = checked_graph()?;
    let (state, rejected) = apply(
        start(graph),
        event_with_size(PAYLOAD_LIMIT + 1)?,
        Out::default(),
    );
    assert_eq!(
        rejected.records,
        vec![
            Record::Host(rejected_payload()),
            Record::Error(ErrorKind::Limit)
        ]
    );
    let (state, out) = apply(state, started(json!(null)), Out::default());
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
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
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
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))
    ));
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, groups, .. } if *firing == FiringId::new(1) && groups.is_empty())));
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    Ok(())
}

#[test]
fn rejected_marker_reconstructs_same_rejection_result() -> Result<(), String> {
    let graph = checked_graph()?;
    let (_, oversized) = apply(
        start(graph),
        event_with_size(PAYLOAD_LIMIT + 1)?,
        Out::default(),
    );
    let graph = checked_graph()?;
    let (_, marker) = apply(start(graph), rejected_payload(), Out::default());
    assert_eq!(marker, oversized);
    Ok(())
}

#[test]
fn payload_far_above_limit_is_rejected_with_marker_and_typed_error() -> Result<(), String> {
    let event = event_with_size(2 * PAYLOAD_LIMIT)?;
    let graph = checked_graph()?;
    let (state, out) = apply(start(graph), event, Out::default());
    assert_eq!(
        out.records,
        vec![
            Record::Host(rejected_payload()),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}
