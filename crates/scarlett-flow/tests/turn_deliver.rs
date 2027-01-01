use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Graph, Node, Retry};
use scarlett_flow::ids::{FiringId, NodeId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("step")],
        edges: Vec::new(),
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

fn running() -> Result<(State, Out), String> {
    let checked =
        check(graph()).map_err(|issues| format!("fixture rejected: {} issues", issues.len()))?;
    let (state, out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"run": 1})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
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
        out,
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
        out,
    );
    assert_eq!(out.commands.len(), 2);
    let first = out
        .commands
        .first()
        .ok_or_else(|| "missing acquire command".to_owned())?;
    assert!(matches!(first, Command::Acquire(_)));
    let second = out
        .commands
        .get(1)
        .ok_or_else(|| "missing start command".to_owned())?;
    assert_eq!(
        second,
        &Command::Start {
            firing: FiringId::new(1),
            node: NodeId::new(0),
            attempt: 1,
            generation: 0,
            scope: scarlett_flow::ids::ScopeId::new(0),
            inputs: vec![Token {
                edge: scarlett_flow::ids::EdgeId::new(u32::MAX),
                from: FiringId::new(0),
                generation: 0,
                payload: Rc::new(serde_json::Value::Null),
            }],
            config: Rc::new(json!({})),
        }
    );
    Ok((state, out))
}

#[test]
fn deliver_unknown_recipient_is_ignored() -> Result<(), String> {
    let checked =
        check(graph()).map_err(|issues| format!("fixture rejected: {} issues", issues.len()))?;
    let (state, out) = apply(
        start(checked),
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!("early"),
        },
        Out::default(),
    );
    assert!(state.errors().is_empty());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(1),
            value: json!("early")
        })]
    );
    assert!(out.commands.is_empty());

    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run": 1})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        out,
    );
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
        out,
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
        out,
    );
    assert!(state.errors().is_empty());
    assert_eq!(out.commands.len(), 2);
    assert!(matches!(out.commands.first(), Some(Command::Acquire(_))));
    assert!(matches!(out.commands.get(1), Some(Command::Start { .. })));
    Ok(())
}

#[test]
fn deliver_newly_admitted_forwards_before_step_started_and_ack_does_not_repeat()
-> Result<(), String> {
    let (state, out) = running()?;
    let (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!({"before": true}),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(1),
            value: json!({"before": true})
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Deliver(json!({"before": true}))
        }]
    );
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    assert!(out.commands.is_empty());
    let (_, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!({"after": 9}),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(1),
            value: json!({"after": 9})
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Deliver(json!({"after": 9}))
        }]
    );
    Ok(())
}

#[test]
fn deliver_during_retry_wait_is_not_forwarded() -> Result<(), String> {
    let mut retry_node = Node::new("retry");
    retry_node.retry = Retry {
        attempts: 2,
        initial_ms: 25,
        factor: 1,
        max_ms: 25,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    let retry_graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![retry_node],
        edges: Vec::new(),
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    let checked = check(retry_graph)
        .map_err(|issues| format!("retry fixture rejected: {} issues", issues.len()))?;
    let (state, out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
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
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"reason":"temporary"})),
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing: FiringId::new(1),
            attempt: 1,
            delay_ms: 25
        }]
    );
    let (_, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!("during-retry"),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(1),
            value: json!("during-retry")
        })]
    );
    assert!(out.commands.is_empty());
    Ok(())
}

#[test]
fn deliver_cancelled_running_does_not_forward() -> Result<(), String> {
    let (state, out) = running()?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(state, Event::Cancel(Target::Root), out);
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Cancel
        }]
    );
    let (_, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!("late"),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(1),
            value: json!("late")
        })]
    );
    assert!(out.commands.is_empty());
    Ok(())
}

#[test]
fn deliver_cancelled_before_step_started_does_not_forward() -> Result<(), String> {
    let (state, out) = running()?;
    let (state, out) = apply(state, Event::Cancel(Target::Root), out);
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Cancel
        }]
    );
    let (_, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!({"before_ack": true}),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(1),
            value: json!({"before_ack": true})
        })]
    );
    assert!(out.commands.is_empty());
    Ok(())
}

#[test]
fn deliver_after_done_does_not_forward() -> Result<(), String> {
    let (state, out) = running()?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("ok")),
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
    assert!(state.finished());
    let (_, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(1),
            value: json!("late"),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Deliver {
                firing: FiringId::new(1),
                value: json!("late")
            }),
            Record::Error(ErrorKind::AfterFinish)
        ]
    );
    assert!(out.commands.is_empty());
    Ok(())
}

#[test]
fn deliver_to_finished_turn_is_dropped_without_error() -> Result<(), String> {
    let (state, out) = running()?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("ok")),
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
    assert!(state.finished());
    let (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(0),
            value: json!("late"),
        },
        out,
    );
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Deliver {
                firing: FiringId::new(0),
                value: json!("late")
            }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(out.commands.is_empty());
    Ok(())
}
