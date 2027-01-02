use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut node = Node::new("typed-config");
    node.config = Rc::new(json!({
        "missing": "${{ params.missing.member }}",
        "number": "${{ params.number }}",
        "guarded": "${{ false && params.secret }}",
        "reference": {"$secret": "redacted"}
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
fn start_renders_typed_missing_numeric_and_lazy_secret_config() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params":{"number":42.5,"secret":{"$secret":"redacted"}}})),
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
            attempt: 1,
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
    let config = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { config, .. } => Some(config),
            _ => None,
        })
        .ok_or_else(|| "start command missing".to_owned())?;
    assert_eq!(config["missing"], json!(null));
    assert_eq!(config["number"], json!(42.5));
    assert_eq!(config["guarded"], json!(false));
    assert_eq!(config["reference"], json!({"$secret":"redacted"}));
    assert!(!config["number"].is_string());
    assert!(!config["missing"].is_string());
    Ok(())
}

#[test]
fn start_renders_zero_numeric_config() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params":{"number":0}})),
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
            attempt: 1,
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
    let config = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { config, .. } => Some(config),
            _ => None,
        })
        .ok_or_else(|| "start command missing".to_owned())?;
    assert_eq!(config["number"], json!(0));
    assert!(!config["number"].is_string());
    Ok(())
}
