use scarlett_flow::{
    check,
    engine::{apply, start, Admission, Command, ErrorKind, Event, Out, Record, RunStatus},
    graph::{Graph, Node, NodeId},
};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> scarlett_flow::CheckedGraph {
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("entry")],
        edges: Vec::new(),
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    match check(graph) {
        Ok(graph) => graph,
        Err(issues) => panic!("invalid test graph: {issues:?}"),
    }
}

fn started(entry: Option<NodeId>) -> Event {
    Event::Started {
        context: Rc::new(json!({"request": "override"})),
        entry,
        execution: 1,
        max_executions: 1,
    }
}

#[test]
fn invalid_forced_override_reports_load_and_admission_errors() {
    let request = started(Some(NodeId::new(9)));
    let (state, out) = apply(
        start(checked_graph()),
        started(Some(NodeId::new(9))),
        Out::default(),
    );

    assert_eq!(
        out.records,
        vec![
            Record::Host(request),
            Record::Error(ErrorKind::UnknownEntryNode),
        ]
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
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

    assert!(out
        .records
        .iter()
        .any(|record| { matches!(record, Record::Error(ErrorKind::UnknownNode)) }));
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Failed,
                ..
            }
        )
    }));
    assert!(out
        .commands
        .iter()
        .all(|command| !matches!(command, Command::Start { .. })));
    assert!(state.finished());
}

#[test]
fn valid_forced_override_admits_first_attempt_without_diagnostics() {
    let request = started(Some(NodeId::new(0)));
    let (state, out) = apply(
        start(checked_graph()),
        started(Some(NodeId::new(0))),
        Out::default(),
    );

    assert_eq!(out.records, vec![Record::Host(request)]);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );

    assert!(out
        .records
        .iter()
        .all(|record| !matches!(record, Record::Error(_))));
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: Some(_),
                attempt: 1,
            }
        )
    }));
}

#[test]
fn invalid_forced_override_does_not_fall_back_to_base_entries() {
    let request = started(Some(NodeId::new(9)));
    let (state, out) = apply(start(checked_graph()), request, Out::default());

    assert!(out
        .records
        .iter()
        .any(|record| { matches!(record, Record::Error(ErrorKind::UnknownEntryNode)) }));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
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

    assert!(out
        .records
        .iter()
        .any(|record| { matches!(record, Record::Error(ErrorKind::UnknownNode)) }));
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Failed,
                ..
            }
        )
    }));
    assert!(out
        .commands
        .iter()
        .all(|command| !matches!(command, Command::Start { .. })));
    assert!(state.finished());
}
