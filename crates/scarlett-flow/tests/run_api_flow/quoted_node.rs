use crate::harness::{Script, TestResult, run_with};
use scarlett_flow::engine::RunStatus;
use serde_json::{Value, json};

fn workflow(producer: &str, expression: &str, bigs: &[&str]) -> String {
    let mut nodes = serde_json::Map::new();
    nodes.insert(
        producer.to_owned(),
        json!({"step": "noop", "config": "${{ 'target-' + input.tag }}", "next": "done"}),
    );
    for big in bigs {
        nodes.insert(
            (*big).to_owned(),
            json!({"step": "noop", "config": "${{ input.large }}", "next": "done"}),
        );
    }
    nodes.insert(
        "done".to_owned(),
        json!({"step": "noop", "join": "all", "config": format!("${{{{ {expression} }}}}")}),
    );
    json!({"name": "quoted-node-key", "finish": "done", "nodes": nodes}).to_string()
}

fn context(key: &str) -> Value {
    json!({"input": {"key": key, "tag": "9", "large": "x".repeat(200_000)}})
}

const BIGS: &[&str] = &["c", "d", "e", "f", "g", "h"];

fn done_output(
    producer: &str,
    expression: &str,
    key: &str,
    bigs: &[&str],
) -> Result<Value, Box<dyn std::error::Error>> {
    let run = run_with(
        &workflow(producer, expression, bigs),
        &Script::new(),
        context(key),
    )?;
    assert_eq!(run.run_status()?, RunStatus::Success);
    assert!(run.errors()?.is_empty());
    run.output("done")
}

#[test]
fn quoted_literal_index_projects_only_the_named_node() -> TestResult {
    assert_eq!(
        done_output("a-b", "nodes['a-b'].output", "a-b", BIGS)?,
        json!("target-9")
    );
    Ok(())
}

#[test]
fn identifier_name_projects_only_the_named_node() -> TestResult {
    assert_eq!(
        done_output("a_b", "nodes.a_b.output", "a_b", BIGS)?,
        json!("target-9")
    );
    Ok(())
}

#[test]
fn dynamic_index_keeps_working() -> TestResult {
    assert_eq!(
        done_output("a-b", "nodes[run.input.key].output", "a-b", &[])?,
        json!("target-9")
    );
    Ok(())
}

#[test]
fn unknown_quoted_name_matches_unknown_identifier() -> TestResult {
    for expression in ["nodes['a-z'].output", "nodes.a_z.output"] {
        let source = workflow("a-b", expression, BIGS);
        let error = match scarlett_flow::yaml::load(&source) {
            Ok(_) => return Err(format!("admitted unknown node: {expression}").into()),
            Err(error) => error,
        };
        assert_eq!(error.message, "UnknownNodeReference", "{expression}");
    }
    Ok(())
}

#[test]
fn quoted_name_with_dots_and_quotes_is_one_node() -> TestResult {
    let name = "p.q\"r";
    assert_eq!(
        done_output(name, "nodes['p.q\"r'].output", "p.q\"r", BIGS)?,
        json!("target-9")
    );
    Ok(())
}
