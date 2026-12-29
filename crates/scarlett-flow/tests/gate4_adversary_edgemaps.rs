use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Rule, Tier};
use serde_json::json;

fn graph() -> Graph {
    let mut source = Node::new("source");
    source.condition = Some("success() && input.kind == 'go'".to_owned());
    source.groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::LowestRank,
            edges: vec![EdgeId::new(0), EdgeId::new(1), EdgeId::new(2)],
        }],
        fallthrough_error: false,
    }];
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.when = Some("success() && token.kind == 'go'".to_owned());
    first.map = Some("token.output + input.delta".to_owned());
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.when = Some("success() && input.kind == 'go'".to_owned());
    second.map = Some("token.output - 2".to_owned());
    let mut ranked = Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(3));
    ranked.when = Some("success() && kv.ready == true".to_owned());
    ranked.rank = Some("kv.rank + 1".to_owned());

    let mut graph = Graph::default();
    graph.nodes = vec![
        source,
        Node::new("plus"),
        Node::new("minus"),
        Node::new("ranked"),
    ];
    graph.edges = vec![first, second, ranked];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(3));
    graph
}

#[test]
fn guarded_edge_programs_read_token_input_and_kv() {
    let checked = check(graph()).unwrap_or_else(|issues| panic!("graph rejected: {issues:?}"));
    let context = json!({
        "status": "success",
        "token": {"kind": "go", "output": 10},
        "input": {"kind": "go", "delta": 3},
        "kv": {"ready": true, "rank": 4}
    });
    assert_eq!(
        checked.programs()["token.output + input.delta"].evaluate(&context),
        Ok(json!(13))
    );
    assert_eq!(
        checked.programs()["token.output - 2"].evaluate(&context),
        Ok(json!(8))
    );
    assert_eq!(
        checked.programs()["kv.rank + 1"].evaluate(&context),
        Ok(json!(5))
    );
    assert_eq!(
        checked.programs()["success() && input.kind == 'go'"].evaluate(&context),
        Ok(json!(true))
    );
}

#[test]
fn distinct_edge_literals_and_operators_remain_distinct_programs() {
    let checked = check(graph()).unwrap_or_else(|issues| panic!("graph rejected: {issues:?}"));
    let plus = &checked.programs()["token.output + input.delta"];
    let minus = &checked.programs()["token.output - 2"];
    let context = json!({"token": {"output": 9}, "input": {"delta": 2}});
    assert_eq!(plus.evaluate(&context), Ok(json!(11)));
    assert_eq!(minus.evaluate(&context), Ok(json!(7)));
}
