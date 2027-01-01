use scarlett_flow::check::check;
use scarlett_flow::engine::{
    apply, start, Admission, Command, ErrorKind, Event, Out, Record, RunStatus, Target,
};
use scarlett_flow::graph::{Graph, Node, Scope};
use scarlett_flow::ids::{FiringId, NodeId, ScopeId};
use scarlett_flow::limits::MAX_LOG_RECORDS;
use serde_json::json;
use std::rc::Rc;

fn one_entry_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut node = Node::new("step");
    node.scope = ScopeId::new(0);
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn two_entry_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut first = Node::new("first");
    first.scope = ScopeId::new(0);
    let mut second = Node::new("second");
    second.scope = ScopeId::new(1);
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![first, second],
        edges: Vec::new(),
        scopes: vec![
            Scope::default(),
            Scope {
                name: "child".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: None,
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn begin(checked: scarlett_flow::CheckedGraph) -> (scarlett_flow::engine::State, usize) {
    let (state, out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!(null)),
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
    (state, out.records.len())
}

#[test]
fn first_acquire_start_is_rejected_at_record_frontier() -> Result<(), String> {
    let (mut state, mut records) = begin(one_entry_graph()?);
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    records += out.records.len();
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
    );
    while records < MAX_LOG_RECORDS - 2 {
        let (next, out) = apply(
            state,
            Event::Deliver {
                firing: FiringId::new(1),
                value: json!("ignored"),
            },
            Out::default(),
        );
        assert_eq!(out.commands, Vec::<Command>::new());
        assert_eq!(out.records.len(), 1);
        assert!(matches!(
            out.records[0],
            Record::Host(Event::Deliver { .. })
        ));
        state = next;
        records += out.records.len();
    }
    let admitted = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 1,
        decision: Admission::Admit,
    };
    let expected_admitted = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 1,
        decision: Admission::Admit,
    };
    let (state, out) = apply(state, admitted, Out::default());
    assert_eq!(
        out.records,
        vec![
            Record::Host(expected_admitted),
            Record::Error(ErrorKind::Limit),
        ]
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.held().next().is_none());
    let errors = state.errors().to_vec();
    let mut state = state;
    for _ in 0..3 {
        let (next, late) = apply(
            state,
            Event::Progress {
                firing: FiringId::new(1),
                attempt: 1,
                value: json!("late"),
            },
            Out::default(),
        );
        assert!(late.records.is_empty());
        assert!(late.commands.is_empty());
        assert_eq!(next.errors(), errors.as_slice());
        state = next;
    }
    assert!(out.commands.iter().all(|command| {
        !matches!(
            command,
            Command::Acquire(_) | Command::Start { .. } | Command::Release(_)
        )
    }));
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Failed,
                    ..
                }
            ))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn overflowing_second_admission_releases_only_the_held_scope() -> Result<(), String> {
    let (mut state, mut records) = begin(two_entry_graph()?);
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    records += out.records.len();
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
            }
        ]
    );
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    records += out.records.len();
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing, .. }] if *scope == ScopeId::new(0) && *firing == FiringId::new(1))
    );
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    while records < MAX_LOG_RECORDS - 2 {
        let (next, out) = apply(
            state,
            Event::Deliver {
                firing: FiringId::new(2),
                value: json!("ignored"),
            },
            Out::default(),
        );
        assert_eq!(out.commands, Vec::<Command>::new());
        assert_eq!(out.records.len(), 1);
        assert!(matches!(
            out.records[0],
            Record::Host(Event::Deliver { .. })
        ));
        state = next;
        records += out.records.len();
    }
    let admitted = Event::Admitted {
        firing: Some(FiringId::new(2)),
        attempt: 1,
        decision: Admission::Admit,
    };
    let expected_admitted = Event::Admitted {
        firing: Some(FiringId::new(2)),
        attempt: 1,
        decision: Admission::Admit,
    };
    let (state, out) = apply(state, admitted, Out::default());
    assert_eq!(
        out.records,
        vec![
            Record::Host(expected_admitted),
            Record::Error(ErrorKind::Limit),
        ]
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.held().next().is_none());
    assert_eq!(
        out.commands
            .iter()
            .filter(
                |command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0))
            )
            .count(),
        1
    );
    assert!(out
        .commands
        .iter()
        .all(|command| { !matches!(command, Command::Acquire(_) | Command::Start { .. }) }));
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Failed,
                    ..
                }
            ))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn kill_drops_held_scope_without_acquiring_next_entry() -> Result<(), String> {
    let (mut state, _) = begin(two_entry_graph()?);
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    assert_eq!(out.commands.len(), 2);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    assert!(out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Acquire(scope) if *scope == ScopeId::new(0))));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(state, Event::Kill(Target::Root), Out::default());
    assert!(out.commands.iter().any(|command| matches!(command, Command::Control { firing, control } if *firing == FiringId::new(1) && matches!(control, scarlett_flow::engine::Control::Kill))));
    assert!(out
        .commands
        .iter()
        .all(|command| !matches!(command, Command::Acquire(scope) if *scope == ScopeId::new(1))));
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    let (state, finished) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Cancelled,
                json!(null),
            ),
        },
        Out::default(),
    );
    assert!(state.held().next().is_none());
    assert!(finished
        .commands
        .iter()
        .any(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0))));
    Ok(())
}
