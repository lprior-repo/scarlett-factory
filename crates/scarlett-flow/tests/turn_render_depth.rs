use scarlett_flow::{
    CheckedGraph, check,
    engine::{Admission, Command, ErrorKind, Event, Out, Record, apply, start},
    graph::{Graph, Node, NodeId, Scope},
    ids::{FiringId, ScopeId},
};
use serde_json::{Map, Value};

fn nested_arrays(depth: usize, leaf: Value) -> Value {
    let mut value = leaf;
    for _ in 0..depth {
        value = Value::Array(vec![value]);
    }
    value
}

fn graph(config_depth: usize) -> Result<CheckedGraph, String> {
    let mut config = Map::new();
    config.insert(
        "nested".to_owned(),
        nested_arrays(
            config_depth,
            Value::String("${{ params.value }}".to_owned()),
        ),
    );
    let mut node = Node::new("render");
    node.scope = ScopeId::new(0);
    node.config = Value::Object(config);
    check(Graph {
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn started(
    state: scarlett_flow::State,
    value: Value,
) -> Result<(scarlett_flow::State, Out), String> {
    let (state, out) = apply(
        state,
        Event::Started {
            context: {
                let mut context = Map::new();
                let mut params = Map::new();
                params.insert("value".to_owned(), value);
                context.insert("params".to_owned(), Value::Object(params));
                Value::Object(context)
            },
            entry: None,
            execution: 0,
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
    Ok((state, out))
}

fn admit_root(state: scarlett_flow::State) -> Result<scarlett_flow::State, String> {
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
    Ok(state)
}

#[test]
fn combined_nested_config_and_input_depth_starts_with_rendered_input() -> Result<(), String> {
    let context_value = nested_arrays(45, Value::String("payload".to_owned()));
    let (state, _) = started(start(graph(18)?), context_value.clone())?;
    let state = admit_root(state)?;
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, config, .. }
            if *firing == FiringId::new(1)
                && *node == NodeId::new(0)
                && *config == {
                    let mut expected = Map::new();
                    expected.insert("nested".to_owned(), nested_arrays(18, context_value.clone()));
                    Value::Object(expected)
                }
    )));
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
    );
    Ok(())
}
#[test]
fn too_deep_template_is_rejected_at_graph_check() -> Result<(), String> {
    assert!(graph(127).is_ok(), "last accepted template depth must pass");
    let error = graph(128).expect_err("next template depth must be rejected");
    assert!(
        error.contains("DigestFailure"),
        "unexpected graph error: {error}"
    );
    Ok(())
}

#[test]
fn shallow_nested_noop_config_and_input_starts_with_rendered_input() -> Result<(), String> {
    let context_value = nested_arrays(2, Value::String("payload".to_owned()));
    let (state, _) = started(start(graph(2)?), context_value.clone())?;
    let state = admit_root(state)?;
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, config, .. }
            if *firing == FiringId::new(1)
                && *node == NodeId::new(0)
                && *config == {
                    let mut expected = Map::new();
                    expected.insert("nested".to_owned(), nested_arrays(2, context_value.clone()));
                    Value::Object(expected)
                }
    )));
    Ok(())
}

#[test]
fn too_deep_input_is_rejected_before_step_admission() -> Result<(), String> {
    let context_value = nested_arrays(65, Value::String("payload".to_owned()));
    let (state, out) = apply(
        start(graph(2)?),
        Event::Started {
            context: {
                let mut context = Map::new();
                let mut params = Map::new();
                params.insert("value".to_owned(), context_value);
                context.insert("params".to_owned(), Value::Object(params));
                Value::Object(context)
            },
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        [
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}

#[test]
fn boundary_input_depth_is_accepted_before_step_admission() -> Result<(), String> {
    let context_value = nested_arrays(61, Value::String("payload".to_owned()));
    let (state, _) = started(start(graph(2)?), context_value.clone())?;
    let state = admit_root(state)?;
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, config, .. }
            if *firing == FiringId::new(1)
                && *node == NodeId::new(0)
                && *config == {
                    let mut expected = Map::new();
                    expected.insert("nested".to_owned(), nested_arrays(2, context_value.clone()));
                    Value::Object(expected)
                }
    )));
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
    );
    Ok(())
}
