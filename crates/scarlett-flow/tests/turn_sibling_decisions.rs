use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

#[test]
fn future_epoch_does_not_consume_pending_sibling_admissions() -> Result<(), String> {
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("first"), Node::new("second")],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: None,
    };
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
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
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(1)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
        ]
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 2,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: Some(FiringId::new(2)),
                attempt: 2,
                decision: Admission::Admit,
            }),
            Record::Error(ErrorKind::UnknownDecision),
        ]
    );
    assert!(out.commands.is_empty());

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Acquire(_)))
            .count(),
        1
    );
    assert_eq!(
        out.commands
            .iter()
            .filter_map(|command| match command {
                Command::Start {
                    firing, attempt: 1, ..
                } => Some(*firing),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![FiringId::new(2)]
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
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Acquire(_)))
            .count(),
        0
    );
    assert_eq!(
        out.commands
            .iter()
            .filter_map(|command| match command {
                Command::Start {
                    firing, attempt: 1, ..
                } => Some(*firing),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![FiringId::new(1)]
    );
    Ok(())
}
