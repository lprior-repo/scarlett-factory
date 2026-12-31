use scarlett_flow::check::check;
use scarlett_flow::engine::{self, Admission, Command, ErrorKind, Event, Record};
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::EdgeId;
use scarlett_flow::limits::MAX_PAYLOAD_BYTES;
use serde_json::json;
use std::rc::Rc;

const CHUNK_BYTES: usize = 131_065;

fn apply_config(config: serde_json::Value) -> Result<(engine::State, engine::Out), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry"), Node::new("finish")];
    graph.nodes[0].config = Rc::new(config);
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![graph.edges[0].id])];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = engine::start(checked);
    let (state, out) = engine::apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"chunk": "a".repeat(CHUNK_BYTES)}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        engine::Out::default(),
    );
    let (state, out) = engine::apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let firing = out.commands.iter().find_map(|command| match command {
        Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } => Some(*firing),
        _ => None,
    });
    let Some(firing) = firing else {
        return Ok((state, out));
    };
    let (state, out) = engine::apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    Ok((state, out))
}

fn assert_config_rejected(config: serde_json::Value) -> Result<(), String> {
    let (state, out) = apply_config(config)?;
    assert!(
        out.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::Evaluation)) })
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| { matches!(command, Command::Start { .. } | Command::Admit { .. }) })
    );
    assert!(state.errors().contains(&ErrorKind::Evaluation));
    Ok(())
}

#[test]
fn repeated_interpolation_in_one_string_exceeds_payload_limit() -> Result<(), String> {
    assert_config_rejected(json!({
        "value": "${{ params.chunk }}${{ params.chunk }}${{ params.chunk }}"
    }))?;
    Ok(())
}

#[test]
fn repeated_interpolation_across_nested_array_exceeds_payload_limit() -> Result<(), String> {
    assert_config_rejected(json!({
        "outer": [[
            "${{ params.chunk }}",
            "${{ params.chunk }}",
            "${{ params.chunk }}"
        ]]
    }))?;
    Ok(())
}

#[test]
fn repeated_interpolation_just_under_payload_limit_starts_with_rendered_config()
-> Result<(), String> {
    let (state, out) = apply_config(json!({
        "value": "${{ params.chunk }}${{ params.chunk }}"
    }))?;
    let expected = json!({"value": "a".repeat(CHUNK_BYTES * 2)});
    let envelope_bytes = serde_json::to_vec(&expected).map_err(|error| error.to_string())?;
    assert!(envelope_bytes.len() < MAX_PAYLOAD_BYTES);
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start { config, .. } if **config == expected
        )
    }));
    assert!(state.errors().is_empty());
    Ok(())
}

#[test]
fn expansion_across_separate_fields_exceeds_payload_limit() -> Result<(), String> {
    assert_config_rejected(json!({
        "first": "${{ params.chunk }}",
        "second": "${{ params.chunk }}",
        "third": "${{ params.chunk }}"
    }))?;
    Ok(())
}
