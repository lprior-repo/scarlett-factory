use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Rule, Tier};
use serde_json::json;

fn ranked_graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("choose"), Node::new("first"), Node::new("second")];

    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.when = Some("${{ params.enabled }}".to_owned());
    first.rank = Some("${{ params.rank }}".to_owned());

    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    second.when = Some("${{ params.enabled }}".to_owned());
    second.map = Some("${{ params.payload }}".to_owned());
    second.rank = Some("${{ params.rank }}".to_owned());

    graph.edges = vec![first, second];
    graph.nodes[0].config = json!({"payload": "${{ params.payload }}"});
    graph.nodes[0].groups = vec![Group {
        tiers: vec![
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(0)],
            },
            Tier {
                rule: Rule::LowestRank,
                edges: vec![EdgeId::new(1)],
            },
        ],
        fallthrough_error: false,
    }];
    graph.entries = vec![NodeId::new(0)];
    graph
}

#[test]
fn nonfirst_tier_map_and_rank_roots_load_and_reuse_compiled_programs() {
    let checked = check(ranked_graph()).expect("rank and map expressions should load");
    assert_eq!(checked.programs().len(), 3);

    let context = json!({
        "params": {"enabled": true, "rank": 7, "payload": {"id": "mapped"}}
    });
    assert_eq!(
        checked.programs()["${{ params.rank }}"].evaluate(&context),
        Ok(json!(7))
    );
    assert_eq!(
        checked.programs()["${{ params.payload }}"].evaluate(&context),
        Ok(json!({"id": "mapped"}))
    );
    assert_eq!(
        checked.programs()["${{ params.enabled }}"].evaluate(&context),
        Ok(json!(true))
    );
}

#[test]
fn invalid_rank_root_is_rejected_when_rank_selection_loads() {
    let mut graph = ranked_graph();
    graph.edges[1].rank = Some("${{ unavailable.rank }}".to_owned());

    let errors = check(graph).expect_err("an unknown rank source must fail selection loading");
    assert!(errors.iter().any(|issue| issue.code == "InvalidExpression"));
}

#[test]
fn zero_rank_boundary_is_evaluated() {
    let checked = check(ranked_graph()).expect("rank expression should load");
    let context = json!({
        "params": {"enabled": true, "rank": 0, "payload": {"id": "mapped"}}
    });

    assert_eq!(
        checked.programs()["${{ params.rank }}"].evaluate(&context),
        Ok(json!(0))
    );
}
