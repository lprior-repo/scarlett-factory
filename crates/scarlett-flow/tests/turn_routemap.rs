use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph(map: &str) -> Result<CheckedGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    edge.map = Some(map.to_owned());
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, Node::new("downstream")],
        edges: vec![edge],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn source_routed(map: &str, outcome: Outcome) -> Result<(State, Out), String> {
    let (state, _) = apply(
        start(graph(map)?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(
        |c| matches!(c, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(1))
    ));
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|c| matches!(c, Command::Start { firing, inputs, .. } if *firing == FiringId::new(1) && inputs[0].from == FiringId::new(0))));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome,
        },
    );
    assert!(
        out.commands
            .iter()
            .any(|c| matches!(c, Command::Resolve { firing, .. } if *firing == FiringId::new(1)))
    );
    Ok(apply(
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
    ))
}

#[test]
fn after_step_map_passes_status_generation_and_kv_transformation() -> Result<(), String> {
    let mut outcome = Outcome::new(Status::Failure, json!(41));
    outcome.kv.insert("bump".to_owned(), json!(7));
    let (state, out) = source_routed(
        "${{ {value: output, status: status, generation: generation, bump: kv.bump} }}",
        outcome,
    )?;
    assert!(out.records.iter().any(|r| matches!(r, Record::Emitted { to, token } if *to == NodeId::new(1) && *token.payload == json!({"value":41,"status":"failure","generation":0,"bump":7}))));
    assert!(out.commands.iter().any(
        |c| matches!(c, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(2))
    ));
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|c| matches!(c, Command::Start { firing, inputs, .. } if *firing == FiringId::new(2) && *inputs[0].payload == json!({"value":41,"status":"failure","generation":0,"bump":7}))));
    Ok(())
}

#[test]
fn after_step_map_valid_constant_null_emits_null_without_evaluation_error() -> Result<(), String> {
    let (state, out) = source_routed("${{ null }}", Outcome::new(Status::Success, json!(41)))?;
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Error(ErrorKind::Evaluation)))
            .count(),
        0
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && *token.payload == json!(null))));
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, attempt, inputs, .. } if *firing == FiringId::new(2) && *attempt == 1 && *inputs[0].payload == json!(null))));
    Ok(())
}

#[test]
fn after_step_map_evaluation_error_emits_null_and_admits_downstream() -> Result<(), String> {
    let (state, out) = source_routed("${{ 1 / 0 }}", Outcome::new(Status::Success, json!(41)))?;
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Error(ErrorKind::Evaluation)))
            .count(),
        1
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && *token.payload == json!(null))));
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, inputs, .. } if *firing == FiringId::new(2) && *inputs[0].payload == json!(null))));
    Ok(())
}
