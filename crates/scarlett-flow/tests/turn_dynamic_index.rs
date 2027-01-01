use scarlett_flow::{check, engine, engine::*, graph::*, ids::*};
use serde_json::{Value, json};
use std::rc::Rc;

fn graph() -> Graph {
    let mut root = Node::new("root");
    let mut build = Node::new("build");
    let mut inspect = Node::new("inspect");
    inspect.config = Rc::new(json!({
        "dynamic_status": "${{ nodes[input.key].status }}",
        "literal_output": "${{ nodes[\"build\"].output }}",
        "whole_nodes": "${{ nodes }}",
        "unknown": "${{ nodes.missing.status }}",
        "computed_kv": "${{ kv[token.key] }}"
    }));
    root.groups = vec![Group::first(vec![EdgeId::new(0)])];
    build.groups = vec![Group::first(vec![EdgeId::new(1)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, build, inspect],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)), {
            let mut edge = Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2));
            edge.map = Some("${{ {key: output.key} }}".to_owned());
            edge
        }],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    }
}

fn apply(state: State, event: Event) -> (State, Out) {
    engine::apply(state, event, Out::default())
}

fn admit(state: State, firing: FiringId) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
}

fn route(state: State, firing: FiringId, edge: EdgeId) -> State {
    apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    )
    .0
}

fn finish(state: State, firing: FiringId, output: Value, kv: Option<(&str, Value)>) -> State {
    let mut outcome = Outcome::new(Status::Success, output);
    if let Some((key, value)) = kv {
        outcome.kv.insert(key.to_owned(), value);
    }
    apply(
        apply(state, Event::StepStarted { firing, attempt: 1 }).0,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    )
    .0
}

#[test]
fn dynamic_node_index_and_projected_values_match_real_engine_state() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = engine::start(checked);
    let (state, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"key": "params-node", "kv_key": "params-kv"}})),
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
    let (state, _) = admit(state, FiringId::new(1));
    let state = finish(state, FiringId::new(1), json!({"root": true}), None);
    let state = route(state, FiringId::new(1), EdgeId::new(0));

    let (state, _) = admit(state, FiringId::new(2));
    let state = finish(
        state,
        FiringId::new(2),
        json!({"artifact": "compiled", "key": "build"}),
        Some(("build", json!("from-build-kv"))),
    );
    let state = route(state, FiringId::new(2), EdgeId::new(1));

    let (state, out) = admit(state, FiringId::new(3));
    let config = out
        .commands
        .into_iter()
        .find_map(|command| match command {
            Command::Start {
                firing,
                node,
                config,
                ..
            } if firing == FiringId::new(3) && node == NodeId::new(2) => Some(config),
            _ => None,
        })
        .ok_or_else(|| "inspect start command missing".to_owned())?;

    assert_eq!(config["dynamic_status"], json!("success"));
    assert_eq!(
        config["literal_output"],
        json!({"artifact": "compiled", "key": "build"})
    );
    assert_eq!(config["computed_kv"], json!("from-build-kv"));
    assert_ne!(config["dynamic_status"], json!("params-node"));
    assert_ne!(config["computed_kv"], json!("params-kv"));
    assert_ne!(config["dynamic_status"], Value::Null);
    assert_ne!(config["computed_kv"], Value::Null);
    assert_eq!(config["unknown"], Value::Null);
    assert_eq!(config["whole_nodes"]["build"]["status"], json!("success"));
    assert_eq!(
        config["whole_nodes"]["build"]["output"],
        json!({"artifact": "compiled", "key": "build"})
    );
    assert_eq!(
        config["whole_nodes"],
        json!({
            "root": {"status": "success", "output": {"root": true}, "generation": 0, "attempts": 1},
            "build": {"status": "success", "output": {"artifact": "compiled", "key": "build"}, "generation": 0, "attempts": 1}
        })
    );
    assert!(state.result(NodeId::new(2)).is_none());
    Ok(())
}

#[test]
fn dynamic_index_picks_indexed_child_only() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = engine::start(checked);
    let (state, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"key": "params-node", "kv_key": "params-kv"}})),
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
    let (state, _) = admit(state, FiringId::new(1));
    let state = finish(state, FiringId::new(1), json!({"root": true}), Some(("root", json!("from-root-kv"))));
    let state = route(state, FiringId::new(1), EdgeId::new(0));

    let (state, _) = admit(state, FiringId::new(2));
    let state = finish(
        state,
        FiringId::new(2),
        json!({"artifact": "compiled", "key": "root"}),
        Some(("build", json!("from-build-kv"))),
    );
    let state = route(state, FiringId::new(2), EdgeId::new(1));

    let (state, out) = admit(state, FiringId::new(3));
    let config = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start {
                firing,
                node,
                config,
                ..
            } if *firing == FiringId::new(3) && *node == NodeId::new(2) => Some(config),
            _ => None,
        })
        .ok_or_else(|| "inspect start command missing".to_owned())?;
    let config = &**config;

    assert_eq!(config["dynamic_status"], json!("success"));
    assert_eq!(config["computed_kv"], json!("from-root-kv"));
    assert_ne!(config["computed_kv"], json!("from-build-kv"));
    assert_eq!(
        config["literal_output"],
        json!({"artifact": "compiled", "key": "root"})
    );
    assert_eq!(config["whole_nodes"]["root"]["status"], json!("success"));
    assert_eq!(config["whole_nodes"]["root"]["output"], json!({"root": true}));
    assert_eq!(
        config["whole_nodes"]["build"]["output"],
        json!({"artifact": "compiled", "key": "root"})
    );
    assert!(state.result(NodeId::new(2)).is_none());
    Ok(())
}
