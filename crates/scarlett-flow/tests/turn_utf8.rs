use scarlett_flow::{
    check,
    engine::{Command, Event, Out, Record, apply, start},
    graph::{Graph, Node, NodeId, Scope},
    ids::FiringId,
};
use serde_json::json;
use std::rc::Rc;

fn graph(node: Node) -> Result<scarlett_flow::CheckedGraph, String> {
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph check failed: {issues:?}"))
}

#[test]
fn attempt_start_renders_utf8_around_interpolation_and_keeps_typed_result() -> Result<(), String> {
    let mut node = Node::new("utf8");
    node.config = Rc::new(json!({
        "text": "before \\é ${{ '🙂' }} after",
        "typed": "${{ 7 }}",
    }));
    let checked = graph(node)?;
    let (state, _) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request": "utf8"})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    let Some(Command::Start { config, .. }) = out
        .commands
        .iter()
        .find(|command| matches!(command, Command::Start { .. }))
    else {
        return Err("attempt admission did not emit Start".to_owned());
    };
    let Some(text) = config.get("text").and_then(serde_json::Value::as_str) else {
        return Err("Start config text was not a string".to_owned());
    };
    assert_eq!(text.as_bytes(), "before \\é 🙂 after".as_bytes());
    assert_eq!(config.get("typed"), Some(&json!(7)));
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Admitted { firing: Some(id), attempt: 1, .. }) if *id == FiringId::new(1))));
    Ok(())
}
