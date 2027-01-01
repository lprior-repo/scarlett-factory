use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut root = Node::new("root");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2), EdgeId::new(3)]),
    ];
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![
            root,
            Node::new("a"),
            Node::new("b"),
            Node::new("c"),
            Node::new("d"),
        ],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(4)),
            Edge::new(EdgeId::new(3), NodeId::new(0), NodeId::new(3)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    for edge in &mut graph.edges {
        edge.when = Some("true".to_owned());
    }
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn running() -> Result<State, String> {
    let (state, out) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request":"branch-groups"})),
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
        Out::default(),
    );
    assert_eq!(out.commands.len(), 2);
    assert!(matches!(out.commands[0], Command::Acquire(_)));
    assert!(matches!(
        out.commands[1],
        Command::Start { firing: id, .. } if id == FiringId::new(1)
    ));
    Ok(state)
}

#[test]
fn first_ties_keep_declaration_order_inside_each_parallel_group() -> Result<(), String> {
    let state = running()?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value":7})),
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value":7})),
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(1),
            attempt: 1,
            groups: vec![
                Proposal {
                    group: 0,
                    tier: Some(0),
                    rule: Rule::First,
                    candidates: vec![Candidate {
                        edge: EdgeId::new(0),
                        weight: 0,
                        target: NodeId::new(2),
                        rank: None,
                        restart: false
                    }],
                },
                Proposal {
                    group: 1,
                    tier: Some(0),
                    rule: Rule::First,
                    candidates: vec![Candidate {
                        edge: EdgeId::new(2),
                        weight: 0,
                        target: NodeId::new(4),
                        rank: None,
                        restart: false
                    }],
                },
            ],
            restart_allowed: false,
        }]
    );
    let (_, out) = apply(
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
                    edge: Some(EdgeId::new(2)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices: vec![
                    Choice {
                        group: 0,
                        edge: Some(EdgeId::new(0)),
                        draw: None,
                        reason: None,
                        blocked: false
                    },
                    Choice {
                        group: 1,
                        edge: Some(EdgeId::new(2)),
                        draw: None,
                        reason: None,
                        blocked: false
                    },
                ],
            }),
            Record::Applied {
                firing: FiringId::new(1),
                group: 0,
                edge: Some(EdgeId::new(0))
            },
            Record::Applied {
                firing: FiringId::new(1),
                group: 1,
                edge: Some(EdgeId::new(2))
            },
            Record::Emitted {
                to: NodeId::new(2),
                token: Token {
                    edge: EdgeId::new(0),
                    from: FiringId::new(1),
                    generation: 0,
                    payload: Rc::new(json!({"value":7}))
                }
            },
            Record::Emitted {
                to: NodeId::new(4),
                token: Token {
                    edge: EdgeId::new(2),
                    from: FiringId::new(1),
                    generation: 0,
                    payload: Rc::new(json!({"value":7}))
                }
            },
        ]
    );
    Ok(())
}

#[test]
fn first_rejects_nonfirst_eligible_edge_atomically() -> Result<(), String> {
    let state = running()?;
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
            outcome: Outcome::new(Status::Success, json!("payload")),
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(2)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        Out::default(),
    );
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::InvalidRouting)))
    );
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Applied { .. }))
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Failed,
                restart: None,
                never_ran: vec![
                    NodeId::new(1),
                    NodeId::new(2),
                    NodeId::new(3),
                    NodeId::new(4),
                ],
            },
        ]
    );
    Ok(())
}

#[test]
fn empty_routing_choices_are_rejected() -> Result<(), String> {
    let state = running()?;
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
            outcome: Outcome::new(Status::Success, json!("payload")),
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![],
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices: vec![],
            }),
            Record::Error(ErrorKind::InvalidRouting),
        ]
    );
    Ok(())
}

#[test]
fn no_group_emits_until_every_group_choice_is_present() -> Result<(), String> {
    let state = running()?;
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
            outcome: Outcome::new(Status::Success, json!("payload")),
        },
        Out::default(),
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Emitted { .. }))
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices: vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false
                }],
            }),
            Record::Error(ErrorKind::InvalidRouting)
        ]
    );
    Ok(())
}
