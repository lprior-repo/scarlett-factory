use scarlett_flow::{
    check,
    engine::{Admission, Command, Event, Out, apply, start},
    graph::{Graph, Node, NodeId, Scope},
    ids::FiringId,
};
use serde_json::json;
use std::rc::Rc;

fn checked_graph(sibling: serde_json::Value) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut node = Node::new("escaped");
    node.config = Rc::new(json!({
        "text": "世 \\${HOME} 界",
        "sibling": sibling,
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
    .map_err(|issues| format!("graph check failed: {issues:?}"))
}

fn started_config(sibling: serde_json::Value) -> Result<Rc<serde_json::Value>, String> {
    let (state, out) = apply(
        start(checked_graph(sibling)?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    if out.commands
        != [Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("root admission was not issued".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if out.commands
        != [Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    {
        return Err("step admission was not issued".to_owned());
    }
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    out.commands
        .into_iter()
        .find_map(|command| match command {
            Command::Start { config, .. } => Some(config),
            _ => None,
        })
        .ok_or_else(|| "start command missing".to_owned())
}

#[test]
fn escaped_dollar_brace_matches_with_null_sibling() -> Result<(), String> {
    let config = started_config(json!(null))?;
    assert_eq!(config["text"], json!("世 ${HOME} 界"));
    assert_eq!(config["sibling"], json!(null));
    Ok(())
}

#[test]
fn escaped_dollar_brace_does_not_leak_into_sibling_branch() -> Result<(), String> {
    let config = started_config(json!({"value": "${{ params.missing }}"}))?;
    assert_eq!(config["text"], json!("世 ${HOME} 界"));
    assert_eq!(config["sibling"], json!({"value": null}));
    Ok(())
}

#[test]
fn escaped_dollar_brace_matches_with_evaluated_null_sibling() -> Result<(), String> {
    let config = started_config(json!("${{ params.missing }}"))?;
    assert_eq!(config["text"], json!("世 ${HOME} 界"));
    assert_eq!(config["sibling"], json!(null));
    Ok(())
}
