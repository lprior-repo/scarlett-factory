use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group {
        tiers: vec![
            Tier {
                rule: Rule::LowestRank,
                edges: vec![EdgeId::new(0), EdgeId::new(1)],
            },
            Tier {
                rule: Rule::LowestRank,
                edges: vec![EdgeId::new(2)],
            },
            Tier {
                rule: Rule::LowestRank,
                edges: vec![EdgeId::new(3)],
            },
        ],
        fallthrough_error: false,
    }];
    let mut first_a = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first_a.rank = Some("${{ null }}".to_owned());
    let mut first_b = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    first_b.rank = Some("${{ null }}".to_owned());
    let mut winner = Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(3));
    winner.rank = Some("${{ input.value }}".to_owned());
    let mut doomed = Edge::new(EdgeId::new(3), NodeId::new(0), NodeId::new(4));
    doomed.rank = Some("${{ failure() }}".to_owned());
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![
            source,
            Node::new("first-a"),
            Node::new("first-b"),
            Node::new("winner"),
            Node::new("doomed"),
        ],
        edges: vec![first_a, first_b, winner, doomed],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(3)),
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn null_rank_tier_falls_through_with_original_input_and_stops_before_failing_tier(
) -> Result<(), String> {
    let (mut state, mut out) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"value": 7})),
            entry: None,
            execution: 0,
            max_executions: 2,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(1),
            attempt: 1,
            groups: vec![Proposal {
                group: 0,
                tier: Some(1),
                rule: Rule::LowestRank,
                candidates: vec![Candidate {
                    edge: EdgeId::new(2),
                    weight: 0,
                    target: NodeId::new(3),
                    rank: Some(7),
                    restart: false,
                }],
            }],
            restart_allowed: true,
        }],
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token }
            if *to == NodeId::new(3) && token.edge == EdgeId::new(2) && *token.payload == json!({"value": 7})
    )));
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_))));
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(firing), attempt: 1 } if *firing == FiringId::new(2)
    )));
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert!(state.errors().is_empty());
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_))));
    Ok(())
}
