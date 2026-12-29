use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Value, json};
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("source"), Node::new("left"), Node::new("right")];
    graph.entries = vec![NodeId::new(0)];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.edges[0].weight = 2;
    graph.edges[1].weight = 3;
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::WeightedRandom,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: true,
    }];
    check(graph).map_err(|issues| format!("weighted graph rejected: {issues:?}"))
}

fn route(edge: u32, draw: Option<u64>) -> Result<(State, Out, Out), String> {
    let mut state = start(checked()?);
    let (next, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"input": "ok"})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
        Out::default(),
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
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
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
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
    assert_eq!(
        out.commands,
        vec![
            Command::Acquire(ScopeId::new(0)),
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
                    payload: Rc::new(Value::Null)
                }],
                config: Rc::new(Value::Object(serde_json::Map::new()))
            }
        ]
    );
    let (next, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    state = next;
    assert!(out.commands.is_empty());
    let (next, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
        Out::default(),
    );
    state = next;
    assert_eq!(out.records.len(), 1);
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(1),
            attempt: 1,
            groups: vec![Proposal {
                group: 0,
                tier: Some(0),
                rule: Rule::WeightedRandom,
                candidates: vec![
                    Candidate {
                        edge: EdgeId::new(0),
                        weight: 2,
                        target: NodeId::new(1),
                        rank: None,
                        restart: false
                    },
                    Candidate {
                        edge: EdgeId::new(1),
                        weight: 3,
                        target: NodeId::new(2),
                        rank: None,
                        restart: false
                    }
                ]
            }],
            restart_allowed: true
        }]
    );
    let host = out;
    let (next, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(edge)),
                draw,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    Ok((next, host, out))
}

#[test]
fn weighted_roll_boundaries_choose_stable_half_open_buckets() -> Result<(), String> {
    for (draw, edge, target) in [(0, 0, 1), (1, 0, 1), (2, 1, 2), (4, 1, 2)] {
        let (state, _, out) = route(edge, Some(draw))?;
        assert_eq!(
            out.records,
            vec![
                Record::Host(Event::Routed {
                    firing: FiringId::new(1),
                    attempt: 1,
                    choices: vec![Choice {
                        group: 0,
                        edge: Some(EdgeId::new(edge)),
                        draw: Some(draw),
                        reason: None,
                        blocked: false
                    }]
                }),
                Record::Applied {
                    firing: FiringId::new(1),
                    group: 0,
                    edge: Some(EdgeId::new(edge))
                },
                Record::Emitted {
                    to: NodeId::new(target),
                    token: Token {
                        edge: EdgeId::new(edge),
                        from: FiringId::new(1),
                        generation: 0,
                        payload: Rc::new(json!({"value": 7}))
                    }
                }
            ]
        );
        assert_eq!(
            out.commands,
            vec![Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            }]
        );
        assert!(!state.finished());
    }
    Ok(())
}

fn assert_invalid(edge: u32, draw: Option<u64>) -> Result<(), String> {
    let (state, _, out) = route(edge, draw)?;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices: vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(edge)),
                    draw,
                    reason: None,
                    blocked: false
                }]
            }),
            Record::Error(ErrorKind::InvalidRouting)
        ]
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Failed,
                restart: None,
                never_ran: vec![NodeId::new(1), NodeId::new(2)]
            }
        ]
    );
    assert_eq!(state.errors(), &[ErrorKind::InvalidRouting]);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}

#[test]
fn weighted_roll_rejects_omitted_draw_without_applying_an_edge() -> Result<(), String> {
    assert_invalid(0, None)
}

#[test]
fn weighted_roll_rejects_edge_not_selected_by_draw() -> Result<(), String> {
    assert_invalid(0, Some(2))?;
    assert_invalid(1, Some(0))
}
