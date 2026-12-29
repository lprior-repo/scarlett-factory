use scarlett_flow::{
    CheckedGraph, check,
    engine::{Admission, Command, ErrorKind, Event, Out, Outcome, Record, Status, apply, start},
    graph::{Graph, Node, NodeId},
    ids::{FiringId, ScopeId},
};
use serde_json::{Map, Value};
use std::rc::Rc;

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.nodes[0].scope = ScopeId::new(0);
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn nested(depth: usize) -> Value {
    let mut value = Value::Null;
    for _ in 0..depth {
        value = Value::Array(vec![value]);
    }
    value
}

fn active_firing() -> Result<scarlett_flow::State, String> {
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(Value::Null),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    if out.commands
        != [Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("root admission was not issued".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if out.commands
        != [Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    {
        return Err("firing admission was not issued".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1)),
    ) {
        return Err("firing start was not issued".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    if !out.commands.is_empty() {
        return Err("step start emitted an unexpected command".to_owned());
    }
    Ok(state)
}

fn assert_limit(out: &Out) {
    assert_eq!(
        out.records,
        [
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
}

#[test]
fn wide_array_and_object_drive_payload_quota_without_secret_output() -> Result<(), String> {
    let secret = "sensitive-wide-payload";
    let array = Value::Array(
        (0..3_000)
            .map(|_| Value::String(format!("{secret}{}", "x".repeat(100))))
            .collect(),
    );
    let mut object = Map::new();
    for index in 0..3_000 {
        object.insert(
            format!("key{index}"),
            Value::String(format!("{secret}{}", "x".repeat(100))),
        );
    }
    for context in [array, Value::Object(object)] {
        let (state, out) = apply(
            start(checked_graph()?),
            Event::Started {
                context: Rc::new(context),
                entry: None,
                execution: 0,
                max_executions: 1,
            },
            Out::default(),
        );
        assert_limit(&out);
        assert_eq!(state.errors(), &[ErrorKind::Limit]);
        let encoded = serde_json::to_string(&out).map_err(|error| error.to_string())?;
        assert!(!encoded.contains(secret));
    }
    Ok(())
}

#[test]
fn depth_boundary_accepts_sixty_four_rejects_sixty_five_and_scalar() -> Result<(), String> {
    let context = Rc::new(nested(64));
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::clone(&context),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        [Record::Host(Event::Started {
            context: Rc::clone(&context),
            entry: None,
            execution: 0,
            max_executions: 1
        })]
    );
    assert_eq!(
        out.commands,
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    assert!(state.errors().is_empty());

    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(nested(65)),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_limit(&out);
    assert_eq!(state.errors(), &[ErrorKind::Limit]);

    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(Value::Null),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        [Record::Host(Event::Started {
            context: Rc::new(Value::Null),
            entry: None,
            execution: 0,
            max_executions: 1
        })]
    );
    assert_eq!(
        out.commands,
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    assert!(state.errors().is_empty());

    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(Value::Null),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        [
            Record::Host(Event::Started {
                context: Rc::new(Value::Null),
                entry: None,
                execution: 0,
                max_executions: 1
            }),
            Record::Error(ErrorKind::InvalidEvent)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::InvalidEvent]);
    Ok(())
}
#[test]
fn deeply_chained_original_is_rejected_with_typed_limit() -> Result<(), String> {
    let mut outcome = Outcome::new(Status::Success, Value::Null);
    for _ in 0..4_000 {
        let mut outer = Outcome::new(Status::Success, Value::Null);
        outer.original = Some(Box::new(outcome));
        outcome = outer;
    }
    let (state, out) = apply(
        active_firing()?,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome,
        },
        Out::default(),
    );
    assert_limit(&out);
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}
