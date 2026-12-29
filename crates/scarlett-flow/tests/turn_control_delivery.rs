use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn running_siblings() -> Result<(State, Out), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("root"), Node::new("cancelled"), Node::new("live")];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].cancel_group = Some("cancelled".to_owned());
    graph.nodes[2].cancel_group = Some("live".to_owned());
    graph.entries = vec![NodeId::new(0)];
    let checked =
        check(graph).map_err(|issues| format!("fixture rejected: {} issues", issues.len()))?;
    let (mut state, mut out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"case":"parallel-control-delivery"})),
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
            outcome: Outcome::new(Status::Success, json!({"root":true})),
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

#[test]
fn cancelled_and_unknown_deliveries_are_logged_while_live_sibling_gets_exact_value()
-> Result<(), String> {
    let (mut state, mut out) = running_siblings()?;
    (state, out) = apply(
        state,
        Event::Cancel(Target::Group("cancelled".to_owned())),
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(2),
            control: Control::Cancel
        }]
    );
    assert!(state.errors().is_empty());

    (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(2),
            value: json!({"cancelled": 1}),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(2),
            value: json!({"cancelled": 1}),
        })]
    );
    assert!(out.commands.is_empty());

    (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(99),
            value: json!({"unknown": 2}),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(99),
            value: json!({"unknown": 2})
        })]
    );
    assert!(out.commands.is_empty());

    (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(3),
            value: json!({"live": [3, 4]}),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(3),
            value: json!({"live": [3, 4]}),
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(3),
            control: Control::Deliver(json!({"live": [3, 4]})),
        }]
    );
    assert!(state.errors().is_empty());
    Ok(())
}

#[test]
fn control_messages_are_delivered_in_submission_order() -> Result<(), String> {
    let (state, _) = running_siblings()?;
    let (state, first) = apply(
        state,
        Event::Cancel(Target::Group("cancelled".to_owned())),
        Out::default(),
    );
    let (state, second) = apply(
        state,
        Event::Kill(Target::Group("live".to_owned())),
        Out::default(),
    );
    let commands = first
        .commands
        .into_iter()
        .chain(second.commands)
        .collect::<Vec<_>>();
    assert_eq!(
        commands,
        vec![
            Command::Control {
                firing: FiringId::new(2),
                control: Control::Cancel,
            },
            Command::Control {
                firing: FiringId::new(3),
                control: Control::Kill,
            },
        ]
    );
    Ok(())
}

#[test]
fn cancellation_escalation_never_delivers_again() -> Result<(), String> {
    let (state, _) = running_siblings()?;
    let (state, cancelled) = apply(
        state,
        Event::Cancel(Target::Group("cancelled".to_owned())),
        Out::default(),
    );
    assert_eq!(
        cancelled.commands,
        vec![Command::Control {
            firing: FiringId::new(2),
            control: Control::Cancel
        }]
    );
    let (state, killed) = apply(
        state,
        Event::Kill(Target::Group("cancelled".to_owned())),
        Out::default(),
    );
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing: FiringId::new(2),
            control: Control::Kill
        }]
    );
    let (_, delivered) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(2),
            value: json!("after-kill"),
        },
        Out::default(),
    );
    assert_eq!(
        delivered.records,
        vec![Record::Host(Event::Deliver {
            firing: FiringId::new(2),
            value: json!("after-kill")
        })]
    );
    assert!(delivered.commands.is_empty());
    Ok(())
}
