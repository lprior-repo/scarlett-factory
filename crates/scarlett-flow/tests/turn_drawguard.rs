use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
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
    graph.edges[1].when = Some("params.pick == 1".to_owned());
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::WeightedRandom,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: true,
    }];
    check(graph).map_err(|issues| format!("weighted graph rejected: {issues:?}"))
}

fn pending() -> Result<State, String> {
    let (state, out) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"params": {"pick": 0}})),
            entry: None,
            execution: 0,
            max_executions: 32,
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
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, .. } if *node == NodeId::new(0) && *firing == FiringId::new(1)
    )));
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
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(1),
            attempt: 1,
            groups: vec![Proposal {
                group: 0,
                tier: Some(0),
                rule: Rule::WeightedRandom,
                candidates: vec![Candidate {
                    edge: EdgeId::new(0),
                    weight: 2,
                    target: NodeId::new(1),
                    rank: None,
                    restart: false,
                }],
            }],
            restart_allowed: true,
        }]
    );
    Ok(state)
}

#[test]
fn weighted_guard_invalid_draw_consumes_request_and_finishes_failed() -> Result<(), String> {
    let (state, out) = apply(
        pending()?,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: Some(0),
                reason: Some("operator selected fallback".to_owned()),
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert_eq!(out.records.len(), 2);
    assert!(matches!(out.records[0], Record::Host(Event::Routed { .. })));
    assert_eq!(out.records[1], Record::Error(ErrorKind::InvalidRouting));
    assert_eq!(state.errors(), &[ErrorKind::InvalidRouting]);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(out.commands.len(), 2);
    assert!(matches!(out.commands[0], Command::Release(scope) if scope == ScopeId::new(0)));
    assert!(matches!(
        out.commands[1],
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    ));
    Ok(())
}

#[test]
fn weighted_guard_accepts_explained_override_from_fresh_state() -> Result<(), String> {
    let (state, out) = apply(
        pending()?,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: Some("operator selected fallback".to_owned()),
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert!(out.records.iter().any(|r| matches!(r, Record::Applied { firing, group: 0, edge: Some(edge) } if *firing == FiringId::new(1) && *edge == EdgeId::new(1))));
    assert!(out.records.iter().any(|r| matches!(r, Record::Emitted { to, token } if *to == NodeId::new(2) && token.edge == EdgeId::new(1) && *token.payload == json!({"value": 7}))));
    assert!(out.commands.iter().any(|c| matches!(c, Command::Admit { firing: Some(firing), attempt: 1 } if *firing == FiringId::new(2))));
    assert!(!state.finished());
    Ok(())
}

#[test]
fn weighted_guard_empty_choices_consumes_request_and_finishes_failed() -> Result<(), String> {
    let (state, out) = apply(
        pending()?,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![],
        },
        Out::default(),
    );
    assert_eq!(out.records.len(), 2);
    assert!(matches!(out.records[0], Record::Host(Event::Routed { .. })));
    assert_eq!(out.records[1], Record::Error(ErrorKind::InvalidRouting));
    assert_eq!(state.errors(), &[ErrorKind::InvalidRouting]);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(out.commands.len(), 2);
    assert!(matches!(out.commands[0], Command::Release(scope) if scope == ScopeId::new(0)));
    assert!(matches!(out.commands[1], Command::Finish { status: RunStatus::Failed, .. }));
    Ok(())
}
