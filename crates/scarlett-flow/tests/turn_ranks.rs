use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn rank_graph(rule: Rule, edges: Vec<Edge>) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("choose"), Node::new("zulu"), Node::new("alpha")];
    graph.edges = edges;
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: false,
    }];
    graph.entries = vec![NodeId::new(0)];
    check(graph).map_err(|errors| format!("graph check failed: {errors:?}"))
}

fn proposal(rule: Rule, edges: Vec<Edge>) -> Result<Proposal, String> {
    let mut state = start(rank_graph(rule, edges)?);
    let (next, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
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
    let firing = FiringId::new(1);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing: id, .. }] if *scope == ScopeId::new(0) && *id == firing)
    );
    let (next, out) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    state = next;
    assert!(out.commands.is_empty());
    let (next, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"answer": 7})),
        },
        Out::default(),
    );
    state = next;
    assert_eq!(out.commands.len(), 1);
    let command = out
        .commands
        .into_iter()
        .next()
        .ok_or_else(|| "finished step emitted no routing command".to_owned())?;
    let Command::Resolve {
        firing: resolved,
        attempt,
        groups,
        restart_allowed,
    } = command
    else {
        return Err(format!(
            "finished step emitted {command:?} instead of routing"
        ));
    };
    assert_eq!((resolved, attempt, restart_allowed), (firing, 1, true));
    assert_eq!(groups.len(), 1);
    let result = groups
        .into_iter()
        .next()
        .ok_or_else(|| "routing command had no groups".to_owned())?;
    let (next, routed) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: result.candidates.first().map(|candidate| candidate.edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert_eq!(
        next.result(NodeId::new(0))
            .map(|value| &*value.output),
        Some(&json!({"answer": 7}))
    );
    let applied = routed
        .records
        .iter()
        .find_map(|record| match record {
            Record::Applied {
                firing: id,
                group,
                edge,
            } => Some((*id, *group, *edge)),
            _ => None,
        })
        .ok_or_else(|| "routing emitted no applied record".to_owned())?;
    assert_eq!(
        applied,
        (
            firing,
            0,
            result.candidates.first().map(|candidate| candidate.edge)
        )
    );
    let emitted_to = routed
        .records
        .iter()
        .find_map(|record| match record {
            Record::Emitted { to, .. } => Some(*to),
            _ => None,
        })
        .ok_or_else(|| "routing emitted no child token".to_owned())?;
    let emitted_payload = routed
        .records
        .iter()
        .find_map(|record| match record {
            Record::Emitted { token, .. } => Some(&*token.payload),
            _ => None,
        })
        .ok_or_else(|| "routing emitted no child token".to_owned())?;
    let candidate = result
        .candidates
        .first()
        .ok_or_else(|| "routing proposal had no candidate".to_owned())?;
    assert_eq!(emitted_to, candidate.target);
    assert_eq!(emitted_payload, &json!({"answer": 7}));
    Ok(result)
}

#[test]
fn lowest_rank_drops_null_rank_candidates() -> Result<(), String> {
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.weight = 9;
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.rank = Some("${{ 4 }}".to_owned());
    let result = proposal(Rule::LowestRank, vec![first, second])?;
    assert_eq!(result.tier, Some(0));
    assert_eq!(result.rule, Rule::LowestRank);
    assert_eq!(result.candidates.len(), 1);
    assert_eq!(result.candidates[0].edge, EdgeId::new(1));
    assert_eq!(result.candidates[0].target, NodeId::new(2));
    assert_eq!(result.candidates[0].rank, Some(4));
    assert_eq!(result.candidates[0].weight, 0);
    Ok(())
}

#[test]
fn highest_weight_keeps_null_rank_candidates() -> Result<(), String> {
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.weight = 9;
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.weight = 1;
    second.rank = Some("${{ 4 }}".to_owned());
    let result = proposal(Rule::HighestWeight, vec![first, second])?;
    assert_eq!(result.tier, Some(0));
    assert_eq!(result.rule, Rule::HighestWeight);
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(result.candidates[0].edge, EdgeId::new(0));
    assert_eq!(result.candidates[0].rank, None);
    assert_eq!(result.candidates[1].edge, EdgeId::new(1));
    assert_eq!(result.candidates[1].rank, Some(4));
    Ok(())
}

#[test]
fn equal_rank_keeps_declaration_order() -> Result<(), String> {
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.rank = Some("${{ 4 }}".to_owned());
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.rank = Some("${{ 4 }}".to_owned());
    let result = proposal(Rule::LowestRank, vec![first, second])?;
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(
        result
            .candidates
            .iter()
            .map(|candidate| candidate.edge)
            .collect::<Vec<_>>(),
        vec![EdgeId::new(0), EdgeId::new(1)]
    );
    Ok(())
}

#[test]
fn equal_weight_uses_target_order() -> Result<(), String> {
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.weight = 8;
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.weight = 8;
    let result = proposal(Rule::HighestWeight, vec![first, second])?;
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(
        result
            .candidates
            .iter()
            .map(|candidate| candidate.edge)
            .collect::<Vec<_>>(),
        vec![EdgeId::new(1), EdgeId::new(0)]
    );
    assert_eq!(result.candidates[0].target, NodeId::new(2));
    assert_eq!(result.candidates[1].target, NodeId::new(1));
    Ok(())
}


#[test]
fn lowest_rank_accepts_zero_as_the_minimum() -> Result<(), String> {
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.rank = Some("${{ 0 }}".to_owned());
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.rank = Some("${{ 4 }}".to_owned());
    let result = proposal(Rule::LowestRank, vec![first, second])?;
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(result.candidates[0].edge, EdgeId::new(0));
    assert_eq!(result.candidates[0].rank, Some(0));
    assert_eq!(result.candidates[1].edge, EdgeId::new(1));
    assert_eq!(result.candidates[1].rank, Some(4));
    Ok(())
}
