use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut root = Node::new("policy");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, Node::new("left"), Node::new("right")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn routing_state() -> Result<State, String> {
    let (state, _) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request":"policy"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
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
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(_), Command::Start { firing, .. }] if *firing == FiringId::new(1))
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
        Out::default(),
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Resolve { groups, .. }] if groups.len() == 2)
    );
    Ok(state)
}

fn choices(blocked_group: Option<u32>) -> Vec<Choice> {
    (0..2)
        .map(|group| {
            let blocked = blocked_group == Some(group);
            Choice {
                group,
                edge: if blocked {
                    None
                } else {
                    Some(EdgeId::new(group))
                },
                draw: None,
                reason: if blocked {
                    Some("policy denied".to_owned())
                } else if group == 0 {
                    Some("operator override".to_owned())
                } else {
                    None
                },
                blocked,
            }
        })
        .collect()
}
#[test]
fn eligible_override_reason_routes_its_group() -> Result<(), String> {
    let (state, out) = apply(
        routing_state()?,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: choices(None),
        },
        Out::default(),
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Applied { group: 0, edge: Some(edge), .. } if *edge == EdgeId::new(0))));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == FiringId::new(1))));
    assert!(
        !state
            .errors()
            .iter()
            .any(|error| *error == ErrorKind::RoutingBlocked)
    );
    Ok(())
}

#[test]
fn blocked_groups_preserve_eligible_siblings() -> Result<(), String> {
    for blocked_group in [0, 1] {
        let (state, out) = apply(
            routing_state()?,
            Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices: choices(Some(blocked_group)),
            },
            Out::default(),
        );
        let applied: Vec<_> = out
            .records
            .iter()
            .filter_map(|record| match record {
                Record::Applied { group, edge, .. } => Some((*group, *edge)),
                _ => None,
            })
            .collect();
        assert_eq!(
            applied,
            vec![
                (
                    0,
                    if blocked_group == 0 {
                        None
                    } else {
                        Some(EdgeId::new(0))
                    }
                ),
                (
                    1,
                    if blocked_group == 1 {
                        None
                    } else {
                        Some(EdgeId::new(1))
                    }
                ),
            ]
        );
        assert_eq!(
            out.records
                .iter()
                .filter(|record| **record == Record::Error(ErrorKind::RoutingBlocked))
                .count(),
            1
        );
        let emitted: Vec<_> = out
            .records
            .iter()
            .filter_map(|record| match record {
                Record::Emitted { to, token } => Some((*to, token.edge)),
                _ => None,
            })
            .collect();
        assert_eq!(
            emitted,
            vec![(
                NodeId::new(if blocked_group == 0 { 2 } else { 1 }),
                EdgeId::new(if blocked_group == 0 { 1 } else { 0 })
            )]
        );
        assert_eq!(
            out.commands
                .iter()
                .filter(|command| matches!(command, Command::Admit { .. }))
                .count(),
            1
        );
        assert!(
            !out.commands
                .iter()
                .any(|command| matches!(command, Command::Start { .. }))
        );
        assert_eq!(state.errors(), &[ErrorKind::RoutingBlocked]);
    }
    Ok(())
}
#[test]
fn no_eligible_arm_falls_through_once_and_finishes_failed() -> Result<(), String> {
    let mut root = Node::new("policy");
    let mut group = Group::first(vec![EdgeId::new(0)]);
    group.fallthrough_error = true;
    root.groups = vec![group];
    let mut edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    edge.when = Some("false".to_owned());
    let graph = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, Node::new("done")],
        edges: vec![edge],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply(
        start(graph),
        Event::Started {
            context: Rc::new(json!({"request":"policy"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: None,
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert_eq!(state.errors(), &[ErrorKind::Fallthrough]);
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Error(ErrorKind::Fallthrough)))
            .count(),
        1
    );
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
