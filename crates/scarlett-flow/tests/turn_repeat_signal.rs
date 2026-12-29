use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn running_steps() -> Result<(State, Out), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("root"), Node::new("one"), Node::new("two")];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].cancel_group = Some("one".to_owned());
    graph.nodes[2].cancel_group = Some("two".to_owned());
    graph.entries = vec![NodeId::new(0)];
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (mut state, mut out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"case":"repeat-signal"})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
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
            outcome: Outcome::new(Status::Success, json!(null)),
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        out,
    );
    for firing in [FiringId::new(2), FiringId::new(3)] {
        (state, out) = apply(
            state,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
            out,
        );
        (state, out) = apply(state, Event::StepStarted { firing, attempt: 1 }, out);
    }
    Ok((state, out))
}

fn controls(out: &Out) -> Vec<(FiringId, Control)> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Control { firing, control } => Some((
                *firing,
                match control {
                    Control::Cancel => Control::Cancel,
                    Control::Kill => Control::Kill,
                    Control::Deliver(value) => Control::Deliver(value.to_owned()),
                },
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn duplicate_cancel_is_quiet_but_duplicate_kill_repeats_for_running_steps() -> Result<(), String> {
    let (state, _) = running_steps()?;
    let (state, first_cancel) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(
        controls(&first_cancel),
        vec![
            (FiringId::new(2), Control::Cancel),
            (FiringId::new(3), Control::Cancel)
        ]
    );
    let (state, duplicate_cancel) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert!(duplicate_cancel.commands.is_empty());

    let (state, first_kill) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(
        controls(&first_kill),
        vec![
            (FiringId::new(2), Control::Kill),
            (FiringId::new(3), Control::Kill)
        ]
    );
    let (state, duplicate_kill) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(
        controls(&duplicate_kill),
        vec![
            (FiringId::new(2), Control::Kill),
            (FiringId::new(3), Control::Kill)
        ]
    );

    let (state, finished_one) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
        Out::default(),
    );
    assert!(finished_one.commands.is_empty());
    let (state, remaining_kill) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(
        controls(&remaining_kill),
        vec![(FiringId::new(3), Control::Kill)]
    );

    let (state, finished_two) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
        Out::default(),
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(finished_two
        .commands
        .iter()
        .any(|command| matches!(command, Command::Release(_))));
    assert!(finished_two.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            ..
        }
    )));
    assert!(!finished_two
        .records
        .iter()
        .any(|record| matches!(record, Record::Applied { .. } | Record::Emitted { .. })));
    Ok(())
}
