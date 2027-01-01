use scarlett_flow::check::check;
use scarlett_flow::expr;
use scarlett_flow::graph::Graph;
use scarlett_flow::yaml;
use serde_json::json;

const SERIAL_BODY: &str = "{step: noop, for_each: {items: [1], parallel: false, max_iterations: 2}, config: \"${{ item }}\", join: any, budget: {max_firings: 1}}";

fn load_error(source: &str) -> Result<(String, usize, usize), String> {
    match yaml::load(source) {
        Ok(_) => Err("expected the workflow to be rejected".to_owned()),
        Err(error) => Ok((error.message, error.line, error.column)),
    }
}

fn issue_codes(graph: serde_json::Value) -> Result<Vec<String>, String> {
    let graph: Graph = serde_json::from_value(graph).map_err(|error| error.to_string())?;
    match check(graph) {
        Ok(_) => Err("expected the graph to be rejected".to_owned()),
        Err(issues) => Ok(issues.into_iter().map(|issue| issue.code.to_owned()).collect()),
    }
}

fn redirect_source(entries: usize) -> String {
    let mut targets = vec!["s"];
    targets.extend(std::iter::repeat_n("b", entries - 1));
    format!(
        "nodes:\n  a: {{parallel: [{}]}}\n  s: {SERIAL_BODY}\n  b: {{join: any}}\n",
        targets.join(",")
    )
}

#[test]
fn quorum_on_a_node_without_incoming_edges_is_invalid() -> Result<(), String> {
    let (message, line, column) = load_error("nodes: {n0: {join: {quorum: 2}}}\n")?;
    assert_eq!((message.as_str(), line, column), ("InvalidQuorum", 1, 13));

    let (message, line, column) = load_error("nodes:\n  n0:\n    join: {quorum: 2}\n")?;
    assert_eq!((message.as_str(), line, column), ("InvalidQuorum", 3, 5));
    Ok(())
}

#[test]
fn quorum_on_a_graph_node_without_incoming_edges_is_invalid() -> Result<(), String> {
    let codes = issue_codes(json!({
        "nodes": [{"name": "n0", "scope": 0, "kind": "noop", "groups": [], "join": {"quorum": 2}}],
        "edges": [],
        "scopes": [{"name": "root"}],
        "entries": [0]
    }))?;
    assert_eq!(codes, vec!["InvalidQuorum".to_owned()]);
    Ok(())
}

#[test]
fn route_nesting_beyond_the_step_bound_is_an_error_not_a_panic() -> Result<(), String> {
    assert!(yaml::load(&redirect_source(4095)).is_ok());
    for entries in [4096, 4097, 5000] {
        let (message, _, _) = load_error(&redirect_source(entries))?;
        assert_eq!(message, "route nesting too large", "{entries} entries");
    }
    Ok(())
}

#[test]
fn a_scope_cycle_through_every_scope_is_invalid() -> Result<(), String> {
    let node = json!({"name": "a", "scope": 0, "kind": "noop", "groups": []});
    let two_cycle = issue_codes(json!({
        "nodes": [node.clone()],
        "edges": [],
        "scopes": [{"name": "r", "parent": 1}, {"name": "s", "parent": 0}],
        "entries": [0]
    }))?;
    assert_eq!(two_cycle, vec!["InvalidScope".to_owned()]);

    let self_parent = issue_codes(json!({
        "nodes": [node.clone()],
        "edges": [],
        "scopes": [{"name": "r", "parent": 0}],
        "entries": [0]
    }))?;
    assert_eq!(
        self_parent,
        vec!["InvalidScope".to_owned(), "InvalidScope".to_owned()]
    );

    let three_cycle = issue_codes(json!({
        "nodes": [node],
        "edges": [],
        "scopes": [
            {"name": "r", "parent": 2},
            {"name": "s", "parent": 0},
            {"name": "t", "parent": 1}
        ],
        "entries": [0]
    }))?;
    assert_eq!(three_cycle, vec!["InvalidScope".to_owned()]);
    Ok(())
}

#[test]
fn scope_reentry_through_a_fresh_node_still_requires_fresh_workspace_on_the_target() -> Result<(), String> {
    let source = "scopes: [A]\nnodes:\n  n1: {scope: A, next: n2}\n  n2: {step: noop, fresh_workspace: true, next: n0}\n  n0: {step: noop, scope: A}\n";
    let (message, line, column) = load_error(source)?;
    assert_eq!(
        (message.as_str(), line, column),
        ("fresh_workspace is required for scope reentry", 5, 7)
    );
    Ok(())
}

#[test]
fn the_lexer_enforces_the_token_limit() -> Result<(), String> {
    let source = format!("1{}", "+1".repeat(1100));
    assert!(source.len() < 4096);
    match expr::parse(&source) {
        Ok(_) => Err("expected the expression to be rejected".to_owned()),
        Err(message) => {
            assert_eq!(message, "expression has too many tokens");
            Ok(())
        }
    }
}

#[test]
fn the_token_limit_reaches_yaml_errors() -> Result<(), String> {
    let long = format!("1{}", "+1".repeat(1100));
    let items = format!(
        "nodes: {{s: {{step: noop, for_each: {{items: \"{long}\", parallel: false, max_iterations: 2}}}}}}\n"
    );
    let (message, line, column) = load_error(&items)?;
    assert_eq!(
        (message.as_str(), line, column),
        ("for_each.items: expression has too many tokens", 1, 12)
    );

    let config = format!("nodes: {{a: {{step: noop, config: \"${{{{ {long} }}}}\"}}}}\n");
    let (message, line, column) = load_error(&config)?;
    assert_eq!(
        (message.as_str(), line, column),
        ("invalid noop config: expression has too many tokens", 1, 12)
    );
    Ok(())
}
