use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

#[test]
fn mapped_edge_keeps_input_context_after_source_closes() -> Result<(), String> {
    let mut entry = Node::new("entry");
    entry.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut upstream = Node::new("upstream");
    upstream.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut source = Node::new("source");
    source.condition = Some("input.prior == null && token.prior == null".to_owned());
    source.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut mapped = Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3));
    mapped.map = Some(
        "${{ {original: input.original, alias: output.original, inputs: inputs[0].original, prior: input.prior, reply: token.reply, indexed: input['prior']} }}".to_owned(),
    );
    let checked = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![entry, upstream, source, Node::new("next")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            mapped,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("{issues:?}"))?;
    let (state, _) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"input": {"prior": "older value"}})),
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
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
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
            outcome: Outcome::new(Status::Success, json!({"original":"distinctive"})),
        },
    );
    let (state, _) = apply(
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
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"original":"distinctive"})),
        },
    );
    let (state, _) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(3),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"original":"other", "reply":true})),
        },
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(3),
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
    let expected = json!({
        "original":"distinctive", "alias":"other", "inputs":"distinctive",
        "prior":null, "reply":null, "indexed":null
    });
    assert!(out.records.iter().any(|record| {
        matches!(record, Record::Emitted { token, .. } if *token.payload == expected)
    }));
    Ok(())
}

fn apply(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

#[test]
fn duplicate_route_submission_does_not_emit_twice() -> Result<(), String> {
    let mut entry = Node::new("entry");
    entry.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let checked = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![entry, Node::new("next")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("{issues:?}"))?;
    let (state, _) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!(null)),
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
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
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
            outcome: Outcome::new(Status::Success, json!({"original":"distinctive"})),
        },
    );
    let (state, first) = apply(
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
    );
    let (_, second) = apply(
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
    );
    assert!(first.records.iter().any(|record| matches!(record, Record::Emitted { .. })));
    assert!(!second.records.iter().any(|record| matches!(record, Record::Emitted { .. })));
    Ok(())
}
