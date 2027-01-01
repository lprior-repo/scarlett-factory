use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Map, Value, json};

fn reference_marker() -> Value {
    let mut marker = Map::new();
    marker.insert(
        "$secret".to_owned(),
        Value::String("DEMO_REFERENCE".to_owned()),
    );
    Value::Object(marker)
}

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut node = Node::new("deploy");
    node.scope = ScopeId::new(0);
    node.config = Rc::new(json!({
        "command": "deploy",
        "settings": {
            "literal": "preserved",
            "exact": "${{ params.value }}",
            "mixed": "region=${{ env.region }}",
            "reference": "${{ params.reference }}",
            "nested": ["fixed", "${{ params.count + 1 }}"]
        }
    }));
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

#[test]
fn start_renders_nested_templates_from_params_and_env() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({
                "params": {
                    "value": {"name": "release"},
                    "count": 4,
                    "reference": reference_marker()
                },
                "env": {"region": "eu-west"}
            })),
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

    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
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
                    payload: Rc::new(json!(null)),
                }],
                config: Rc::new(json!({
                    "command": "deploy",
                    "settings": {
                        "literal": "preserved",
                        "exact": {"name": "release"},
                        "mixed": "region=eu-west",
                        "reference": reference_marker(),
                        "nested": ["fixed", 5]
                    }
                }))
            }
        ]
    );
    Ok(())
}

#[test]
fn start_renders_zero_count_in_nested_template() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({
                "params": {
                    "value": {"name": "release"},
                    "count": 0,
                    "reference": reference_marker()
                },
                "env": {"region": "eu-west"}
            })),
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
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let command = out
        .commands
        .iter()
        .find(|command| matches!(command, Command::Start { .. }))
        .ok_or_else(|| "missing start command".to_owned())?;
    match command {
        Command::Start { config, .. } => {
            assert_eq!(config["settings"]["nested"], json!(["fixed", 1]));
        }
        other => return Err(format!("unexpected command: {other:?}")),
    }
    Ok(())
}
