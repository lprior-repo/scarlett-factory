use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph(condition: &str) -> Graph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut guarded = Node::new("guarded");
    guarded.condition = Some(condition.to_owned());
    guarded.groups = vec![Group::first(vec![EdgeId::new(1)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, guarded, Node::new("terminal")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    }
}

fn apply(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn admit_run(state: State) -> State {
    let (state, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
    .0
}

fn route(firing: u32, edge: u32) -> Event {
    Event::Routed {
        firing: FiringId::new(firing),
        attempt: 1,
        choices: vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(edge)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    }
}

#[test]
fn matching_condition_starts_guarded_firing_at_boundary_value() -> Result<(), String> {
    let checked = check(graph("input.kind == 'go'"))
        .map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = admit_run(start(checked));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"kind": "go"})),
        },
    );
    let (state, _) = apply(state, route(1, 0));
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(2))
    ));
    Ok(())
}

#[test]
fn false_condition_creates_skipped_firing_and_routes_its_null_payload() -> Result<(), String> {
    let checked = check(graph("input.kind == 'stop'"))
        .map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = admit_run(start(checked));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"kind": "go"})),
        },
    );
    let (state, out) = apply(state, route(1, 0));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == FiringId::new(2))));
    let (state, out) = apply(state, route(2, 1));
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Skipped)
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token, .. } if *to == NodeId::new(2) && *token.payload == json!(null))));
    assert!(!out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(2))
    ));
    Ok(())
}

#[test]
fn false_condition_preserves_nonnull_input_through_mapped_next_edge() -> Result<(), String> {
    let mut workflow = graph("input.kind == 'stop'");
    workflow.edges[1].map = Some("input.kind".to_owned());
    let checked = check(workflow).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = admit_run(start(checked));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"kind": "go"})),
        },
    );
    let (state, _) = apply(state, route(1, 0));
    let (state, out) = apply(state, route(2, 1));
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Skipped)
    );
    assert!(!out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(2))
    ));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(2) && *token.payload == json!("go"))));
    Ok(())
}

#[test]
fn condition_evaluation_error_fails_guard_without_admission() -> Result<(), String> {
    let checked = check(graph("1 / 0")).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = admit_run(start(checked));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"kind": "go"})),
        },
    );
    let (state, out) = apply(state, route(1, 0));
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Failure)
    );
    assert!(state.errors().contains(&ErrorKind::Evaluation));
    assert!(
        out.records
            .iter()
            .any(|record| record == &Record::Error(ErrorKind::Evaluation))
    );
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(2))));
    Ok(())
}
