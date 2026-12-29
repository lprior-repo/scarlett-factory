use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked(weights: [u32; 2]) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("source"), Node::new("left"), Node::new("right")];
    graph.entries = vec![NodeId::new(0)];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.edges[0].weight = weights[0];
    graph.edges[1].weight = weights[1];
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::WeightedRandom,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: true,
    }];
    check(graph).map_err(|issues| format!("weighted graph rejected: {issues:?}"))
}

fn route(weights: [u32; 2], edge: u32, draw: u64) -> Result<Out, String> {
    let (mut state, out) = apply(
        start(checked(weights)?),
        Event::Started {
            context: Rc::new(json!({"input": "ok"})),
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
    assert_eq!(out.commands.len(), 2);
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
    assert_eq!(out.commands.len(), 1);
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(edge)),
                draw: Some(draw),
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    Ok(out)
}

#[test]
fn minimum_weight_is_accepted_at_u64_draw_boundaries() -> Result<(), String> {
    let out = route([1, 7], 0, 0)?;
    assert!(out.records.iter().any(|record| matches!(record, Record::Applied { edge: Some(edge), .. } if *edge == EdgeId::new(0))));
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(1)))
    );

    let out = route([1, 7], 1, u64::MAX)?;
    assert!(out.records.iter().any(|record| matches!(record, Record::Applied { edge: Some(edge), .. } if *edge == EdgeId::new(1))));
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(2)))
    );
    Ok(())
}

#[test]
fn near_u32_max_weights_sum_without_overflow() -> Result<(), String> {
    let max = u32::MAX;
    let total = u64::from(max - 1) + u64::from(max);
    for (draw, edge) in [(0, 0), (u64::from(max - 1), 1), (total - 1, 1)] {
        let out = route([max - 1, max], edge, draw)?;
        assert!(out.records.iter().any(|record| matches!(record, Record::Applied { edge: Some(actual), .. } if *actual == EdgeId::new(edge))));
        assert!(
            out.records
                .iter()
                .any(|record| matches!(record, Record::Emitted { .. }))
        );
    }
    Ok(())
}

#[test]
fn raw_draw_u64_max_uses_explicit_modulo_winner() -> Result<(), String> {
    let total = 11_u64;
    let winner = u64::MAX % total;
    let expected = if winner < 4 { 0 } else { 1 };
    let out = route([4, 7], expected, u64::MAX)?;
    assert!(out.records.iter().any(|record| matches!(record, Record::Applied { edge: Some(actual), .. } if *actual == EdgeId::new(expected))));
    Ok(())
}

#[test]
fn wrong_winner_is_rejected_before_emission_and_fresh_correct_answer_succeeds() -> Result<(), String>
{
    let wrong = route([4, 7], 0, 4)?;
    assert_eq!(
        wrong.records.last(),
        Some(&Record::Error(ErrorKind::InvalidRouting))
    );
    assert!(
        !wrong
            .records
            .iter()
            .any(|record| matches!(record, Record::Applied { .. } | Record::Emitted { .. }))
    );
    let correct = route([4, 7], 1, 4)?;
    assert!(correct.records.iter().any(|record| matches!(record, Record::Applied { edge: Some(actual), .. } if *actual == EdgeId::new(1))));
    assert!(
        correct
            .records
            .iter()
            .any(|record| matches!(record, Record::Emitted { .. }))
    );
    Ok(())
}

#[test]
fn draw_equal_to_total_wraps_to_first_weighted_edge() -> Result<(), String> {
    let out = route([4, 7], 0, 11)?;
    assert!(out.records.iter().any(|record| matches!(record, Record::Applied { edge: Some(actual), .. } if *actual == EdgeId::new(0))));
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(1)))
    );
    Ok(())
}
