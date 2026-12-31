use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::EdgeId;
use serde_json::json;
use std::rc::Rc;

fn base_graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("start"), Node::new("finish")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![graph.edges[0].id])];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

#[test]
fn nested_config_interpolation_handles_escaped_quotes_and_closing_delimiters() {
    let mut graph = base_graph();
    let source = r#"${{ concat("left \"quoted }}\" ", params.label) }}"#;
    graph.nodes[0].config = Rc::new(json!({"nested": {"message": source}}));

    let checked =
        check(graph).unwrap_or_else(|_| panic!("valid nested interpolation was rejected"));
    let program = checked
        .programs()
        .get(source)
        .unwrap_or_else(|| panic!("nested interpolation was not compiled"));
    assert_eq!(
        program.evaluate(&json!({"params": {"label": "right"}})),
        Ok(json!(r#"left "quoted }}" right"#))
    );
}

#[test]
fn mixed_config_text_compiles_two_distinct_interpolations() {
    let mut graph = base_graph();
    let first = "${{ params.first }}";
    let second = "${{ params.second + 2 }}";
    graph.nodes[0].config = Rc::new(json!({
        "message": format!("prefix {first} middle {second} suffix")
    }));

    let checked = check(graph).unwrap_or_else(|_| panic!("mixed interpolation was rejected"));
    assert_eq!(checked.programs().len(), 2);
    assert_eq!(
        checked.programs()[first].evaluate(&json!({"params": {"first": "A"}})),
        Ok(json!("A"))
    );
    assert_eq!(
        checked.programs()[second].evaluate(&json!({"params": {"second": 40}})),
        Ok(json!(42))
    );
}

#[test]
fn malformed_interpolation_after_valid_expression_blocks_admission() {
    let mut graph = base_graph();
    graph.nodes[0].config = Rc::new(json!({
        "message": "prefix ${{ params.good }} then ${{ params.bad"
    }));

    let issues = check(graph).unwrap_err();
    assert!(issues.iter().any(|issue| issue.code == "InvalidExpression"));
}
