use scarlett_flow::check::check;
use scarlett_flow::expr::{Expr, parse};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};
use scarlett_flow::program::Program;
use serde_json::json;

fn values(count: usize) -> String {
    (0..count)
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn graph_with_condition(condition: String) -> Graph {
    let mut source = Node::new("source");
    source.condition = Some(condition);
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut graph = Graph::default();
    graph.nodes = vec![source, Node::new("finish")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

fn has_code(issues: &[scarlett_flow::Issue], code: &str) -> bool {
    issues.iter().any(|issue| issue.code == code)
}

#[test]
fn flat_wide_arrays_compile_and_evaluate_actual_length() {
    for count in [300, 333] {
        let source = format!("len([{}])", values(count));
        let expression = parse(&source).expect("wide flat array should parse");
        let program = Program::compile(&expression).expect("wide flat array should compile");

        assert_eq!(program.evaluate(&json!({})), Ok(json!(count)));
    }
}

#[test]
fn flat_wide_arrays_are_admitted_in_graph_conditions() {
    for count in [300, 333] {
        let source = format!("len([{}]) == {count}", values(count));
        let checked = check(graph_with_condition(source))
            .expect("wide flat array condition should be admitted");
        assert_eq!(checked.graph().nodes.len(), 2);
    }
}

#[test]
fn unknown_root_near_array_tail_is_rejected_after_false_branch() {
    for count in [300, 333] {
        let mut items = (0..count)
            .map(|value| Expr::Literal(json!(value)))
            .collect::<Vec<_>>();
        items.push(Expr::Name("not_a_context_name".to_owned()));
        let malformed = Expr::Binary(
            "&&".to_owned(),
            Box::new(Expr::Literal(json!(false))),
            Box::new(Expr::Call("len".to_owned(), vec![Expr::List(items)])),
        );

        assert!(Program::compile(&malformed).is_err());

        let source = format!(
            "false && len([{}, not_a_context_name]) == {}",
            values(count),
            count + 1
        );
        let issues =
            check(graph_with_condition(source)).expect_err("unknown root must reject graph");
        assert!(has_code(&issues, "InvalidExpression"));
    }
}
