use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn running_siblings() -> Option<(State, Out)> {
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

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(_) => {
            assert!(false, "sibling graph must be checked");
            return None;
        }
    };
    let mut state = start(checked);
    let mut out = Out::default();

    (state, out) = apply(
        state,
        Event::Started {
            context: json!({"request":"kill-sibling"}),
            entry: None,
            execution: 0,
            max_executions: 32,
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

    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    assert_eq!(out.records.len(), 2);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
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
    assert_eq!(out.commands.len(), 2);
    assert_eq!(out.commands[0], Command::Acquire(ScopeId::new(0)));
    assert_eq!(
        out.commands[1],
        Command::Start {
            firing: FiringId::new(1),
            node: NodeId::new(0),
            attempt: 1,
            generation: 0,
            scope: ScopeId::new(0),
            inputs: vec![Token {
                edge: EdgeId::new(u32::MAX),
                from: FiringId::new(0),
                generation: 0,
                payload: json!(null),
            }],
            config: json!({}),
        }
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
    let choices = vec![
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
    ];
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices,
        },
        out,
    );
    assert_eq!(out.records.len(), 5);
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(3)),
                attempt: 1
            },
        ]
    );

    for id in [FiringId::new(2), FiringId::new(3)] {
        (state, out) = apply(
            state,
            Event::Admitted {
                firing: Some(id),
                attempt: 1,
                decision: Admission::Admit,
            },
            out,
        );
        assert_eq!(
            out.commands,
            vec![Command::Start {
                firing: id,
                node: if id == FiringId::new(2) {
                    NodeId::new(1)
                } else {
                    NodeId::new(2)
                },
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(0),
                inputs: vec![Token {
                    edge: EdgeId::new(if id == FiringId::new(2) { 0 } else { 1 }),
                    from: FiringId::new(1),
                    generation: 0,
                    payload: json!({"root":true})
                }],
                config: json!({}),
            }]
        );
        (state, out) = apply(
            state,
            Event::StepStarted {
                firing: id,
                attempt: 1,
            },
            out,
        );
    }
    Some((state, out))
}

#[test]
fn killing_one_group_leaves_outside_sibling_running() -> Result<(), String> {
    let (mut state, mut out) = running_siblings()
        .ok_or_else(|| "sibling setup did not produce a running state".to_owned())?;
    (state, out) = apply(state, Event::Kill(Target::Group("one".to_owned())), out);
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(2),
            control: Control::Kill
        }]
    );
    assert!(!state.finished());
    assert!(state.errors().is_empty());

    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
        out,
    );
    assert!(out.commands.is_empty());
    assert!(!state.finished());
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Cancelled)
    );
    assert!(state.result(NodeId::new(2)).is_none());

    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling":true})),
        },
        out,
    );
    assert!(!state.finished());
    let (next_state, _) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    state = next_state;
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert_eq!(
        state.result(NodeId::new(2)).map(|result| result.status),
        Some(Status::Success)
    );
    Ok(())
}

#[test]
fn cancelling_one_group_does_not_control_or_cancel_the_other_group() -> Result<(), String> {
#[test]
fn delivering_null_to_a_running_sibling_preserves_the_null_value() -> Result<(), String> {
    let (state, out) = running_siblings()
        .ok_or_else(|| "sibling setup did not produce a running state".to_owned())?;
    let (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(3),
            value: json!(null),
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(3),
            control: Control::Deliver(json!(null))
        }]
    );
    assert!(!state.finished());
    Ok(())
}
    let (mut state, mut out) = running_siblings()
        .ok_or_else(|| "sibling setup did not produce a running state".to_owned())?;
    (state, out) = apply(state, Event::Cancel(Target::Group("one".to_owned())), out);
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(2),
            control: Control::Cancel
        }]
    );
    assert!(!state.finished());

    (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(3),
            value: json!({"answer":7}),
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(3),
            control: Control::Deliver(json!({"answer":7}))
        }]
    );
    assert!(!state.finished());

    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
        out,
    );
    assert!(!state.finished());
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Cancelled)
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling":true})),
        },
        out,
    );
    assert!(!state.finished());
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    assert!(!state.finished());
    let (next_state, _) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    state = next_state;
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert_eq!(
        state.result(NodeId::new(2)).map(|result| result.status),
        Some(Status::Success)
    );
    Ok(())
}

#[test]
fn delivering_null_to_a_running_sibling_preserves_the_null_value() -> Result<(), String> {
    let (state, out) = running_siblings()
        .ok_or_else(|| "sibling setup did not produce a running state".to_owned())?;
    let (state, out) = apply(
        state,
        Event::Deliver {
            firing: FiringId::new(3),
            value: json!(null),
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(3),
            control: Control::Deliver(json!(null))
        }]
    );
    assert!(!state.finished());
    Ok(())
}
