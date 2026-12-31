use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> scarlett_flow::CheckedGraph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("root"), Node::new("child")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    match check(graph) {
        Ok(graph) => graph,
        Err(_) => panic!("fixture graph rejected"),
    }
}

fn open_route() -> (State, Out) {
    let mut state = start(checked());
    let mut out = Out::default();
    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"kill-route"})),
            entry: None,
            execution: 1,
            max_executions: 1,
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
            outcome: Outcome::new(Status::Success, json!({"answer":42})),
        },
        out,
    );
    (state, out)
}

fn choice() -> Choice {
    Choice {
        group: 0,
        edge: Some(EdgeId::new(0)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

#[test]
fn killed_open_route_rejects_late_answer_without_tokens() {
    let (state, out) = open_route();
    let (state, killed) = apply(state, Event::Kill(Target::Root), out);
    assert_eq!(
        killed.records,
        vec![Record::Host(Event::Kill(Target::Root))]
    );
    assert!(
        !killed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Start { .. }))
    );

    let (state, late) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice()],
        },
        Out::default(),
    );
    assert_eq!(
        late.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices: vec![choice()],
            }),
            Record::Error(ErrorKind::UnknownDecision),
        ]
    );
    assert!(late.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::UnknownDecision]);
    assert!(
        !late
            .records
            .iter()
            .any(|record| matches!(record, Record::Emitted { .. } | Record::Applied { .. }))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
}

#[test]
fn killing_open_route_emits_no_child_token() {
    let (state, out) = open_route();
    let (state, killed) = apply(state, Event::Kill(Target::Root), out);
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(
        killed.records,
        vec![Record::Host(Event::Kill(Target::Root))]
    );
    assert!(
        !killed
            .records
            .iter()
            .any(|record| matches!(record, Record::Emitted { .. }))
    );
    assert!(
        !killed
            .records
            .iter()
            .any(|record| matches!(record, Record::Applied { .. }))
    );
    assert!(
        !killed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Start { .. }))
    );
}

#[test]
fn cancelled_root_keeps_open_route_valid() {
    let (state, out) = open_route();
    let (state, cancelled) = apply(state, Event::Cancel(Target::Root), out);
    assert_eq!(
        cancelled.records,
        vec![Record::Host(Event::Cancel(Target::Root))]
    );
    assert!(cancelled.commands.is_empty());
    assert!(!state.finished());

    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice()],
        },
        Out::default(),
    );
    assert_eq!(
        routed.records.first(),
        Some(&Record::Host(Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice()],
        }))
    );
    assert!(
        routed
            .records
            .iter()
            .any(|record| matches!(record, Record::Applied {
        firing, group: 0, edge: Some(edge)
    } if *firing == FiringId::new(1) && *edge == EdgeId::new(0)))
    );
    assert!(
        routed
            .records
            .iter()
            .any(|record| matches!(record, Record::Emitted {
        to, token
    } if *to == NodeId::new(1)
        && token.from == FiringId::new(1)
        && token.edge == EdgeId::new(0)
        && &*token.payload == &json!({"answer":42})))
    );
    assert!(
        !routed
            .records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::UnknownDecision)))
    );
    assert!(
        !routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
}

#[test]
fn cancelled_root_accepts_route_then_child_cancels() {
    let (state, out) = open_route();
    let (state, _) = apply(state, Event::Cancel(Target::Root), out);
    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice()],
        },
        Out::default(),
    );
    assert!(
        routed
            .records
            .iter()
            .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(1)))
    );
    assert_eq!(
        routed.commands,
        vec![Command::Resolve {
            firing: FiringId::new(2),
            attempt: 1,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    assert!(!state.finished());
    let (state, child) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(
        child
            .records
            .iter()
            .any(|record| matches!(record, Record::Host(Event::Routed {
        firing, attempt: 1, choices
    }) if *firing == FiringId::new(2) && choices.is_empty()))
    );
    assert!(
        !child
            .records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::UnknownDecision)))
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Cancelled)
    );
    assert!(
        child
            .commands
            .iter()
            .any(|command| matches!(command, Command::Release(_)))
    );
    assert!(child.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            ..
        }
    )));
    assert!(
        !child
            .commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Start { .. }))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
}

#[test]
fn killed_turn_is_removed_from_later_admissions() {
    let (state, out) = open_route();
    let (state, _) = apply(state, Event::Kill(Target::Root), out);
    let (state, admitted) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 2,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        !admitted
            .commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Start { .. }))
    );
    assert!(
        !admitted
            .records
            .iter()
            .any(|record| matches!(record, Record::Applied { .. } | Record::Emitted { .. }))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
}
