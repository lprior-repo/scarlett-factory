use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId, Rule, Tier};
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

fn issue_code(graph: Graph) -> &'static str {
    match check(graph) {
        Ok(_) => "",
        Err(issues) => issues
            .iter()
            .find(|issue| issue.code == "InvalidExpression")
            .map_or("", |issue| issue.code),
    }
}

#[test]
fn unknown_name_is_rejected_inside_deep_nested_settings() {
    let mut graph = base_graph();
    graph.nodes[0].config = Rc::new(json!({"outer": [{"inner": {"value": "${{ settings.hidden.name }}"}}]}));

    assert_eq!(issue_code(graph), "InvalidExpression");
}

#[test]
fn prefixed_multiple_interpolations_reject_an_unknown_second_root() {
    let mut graph = base_graph();
    graph.nodes[0].config = Rc::new(json!({
        "message": "prefix ${{ params.value }} and ${{ hidden.value }}"
    }));

    assert_eq!(issue_code(graph), "InvalidExpression");
}

#[test]
fn quoted_delimiters_and_multiple_sources_compile_and_evaluate() -> Result<(), String> {
    let mut graph = base_graph();
    let quoted = "${{ params.label + \"}}\" }}";
    let arithmetic = "${{ params.amount + 2 }}";
    graph.nodes[0].config = Rc::new(json!({
        "first": quoted,
        "second": arithmetic,
        "repeat": arithmetic
    }));

    let checked =
        check(graph).map_err(|_| "quoted delimiters and valid sources should admit".to_owned())?;
    assert_eq!(checked.programs().len(), 2);
    assert_eq!(
        checked
            .programs()
            .get(quoted)
            .and_then(|program| program.evaluate(&json!({"params": {"label": "ok"}})).ok()),
        Some(json!("ok}}"))
    );
    assert_eq!(
        checked
            .programs()
            .get(arithmetic)
            .and_then(|program| program.evaluate(&json!({"params": {"amount": 40}})).ok()),
        Some(json!(42))
    );
    Ok(())
}

#[test]
fn empty_template_and_missing_node_identifier_are_rejected_at_definition_time() {
    for source in ["${{ }}", "${{ nodes. }}"] {
        let mut graph = base_graph();
        graph.nodes[0].config = Rc::new(json!({"value": source}));
        assert_eq!(issue_code(graph), "InvalidExpression", "{source}");
    }
}

#[test]
fn malformed_expression_wrapper_is_rejected_in_node_settings() {
    let mut graph = base_graph();
    graph.nodes[0].config = Rc::new(json!({"value": "${{ params.value"}));

    assert_eq!(issue_code(graph), "InvalidExpression");
}

#[test]
fn malformed_object_interpolation_wrapper_is_rejected_but_paired_wrapper_admits() {
    let mut malformed = base_graph();
    malformed.nodes[0].config = Rc::new(json!({"value": "${{ {\"a\": 1}}"}));
    assert_eq!(issue_code(malformed), "InvalidExpression");

    let mut valid = base_graph();
    valid.nodes[0].config = Rc::new(json!({"value": "${{ {\"a\": 1} }}"}));
    assert!(check(valid).is_ok());
}
#[test]
fn malformed_arm_map_when_and_rank_are_rejected() {
    for field in ["map", "when", "rank"] {
        let mut graph = base_graph();
        match field {
            "map" => graph.edges[0].map = Some("${{ params.value".to_owned()),
            "when" => graph.edges[0].when = Some("${{ params.value".to_owned()),
            "rank" => graph.edges[0].rank = Some("${{ params.value".to_owned()),
            _ => {}
        }
        assert_eq!(issue_code(graph), "InvalidExpression", "{field}");
    }
}

#[test]
fn invalid_fanout_item_expression_is_rejected() {
    let mut graph = base_graph();
    graph.nodes[0].fanout = Some(scarlett_flow::graph::Fanout {
        items: "${{ unknown_items }}".to_owned(),
        until: Some(NodeId::new(1)),
        max_parallel: 1,
        fail_fast: false,
    });

    assert_eq!(issue_code(graph), "InvalidExpression");
}

#[test]
fn identical_sources_are_interned_and_compiled_program_evaluates() -> Result<(), String> {
    let mut graph = base_graph();
    let source = "${{ params.amount + 2 }}";
    graph.nodes[0].condition = Some(source.to_owned());
    graph.nodes[0].config = Rc::new(json!({"nested": {"value": source}}));

    let checked = check(graph).map_err(|_| "valid expressions should admit".to_owned())?;
    assert_eq!(checked.programs().len(), 1);
    let program = checked
        .programs()
        .get(source)
        .ok_or_else(|| "source is compiled".to_owned())?;
    assert_eq!(
        program.evaluate(&json!({"params": {"amount": 40}})),
        Ok(json!(42))
    );
    Ok(())
}

#[test]
fn valid_arm_map_when_and_rank_are_compiled() -> Result<(), String> {
    let mut graph = base_graph();
    graph.edges[0].map = Some("${{ params.value }}".to_owned());
    graph.edges[0].when = Some("${{ params.enabled }}".to_owned());
    graph.edges[0].rank = Some("${{ params.rank }}".to_owned());
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::LowestRank,
            edges: vec![graph.edges[0].id],
        }],
        fallthrough_error: false,
    }];

    let checked = check(graph).map_err(|_| "valid arm expressions should admit".to_owned())?;
    assert_eq!(checked.programs().len(), 3);
    assert_eq!(
        checked
            .programs()
            .get("${{ params.value }}")
            .and_then(|p| p.evaluate(&json!({"params": {"value": "mapped"}})).ok()),
        Some(json!("mapped"))
    );
    Ok(())
}
