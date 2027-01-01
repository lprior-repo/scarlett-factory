use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope};
use scarlett_flow::Issue;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

#[test]
fn scope_reentry_warnings_stay_with_their_branch_sources() -> Result<(), Vec<Issue>> {
    let mut nodes = (0..10)
        .map(|index| Node::new(format!("node_{index}")))
        .collect::<Vec<_>>();
    for index in [2, 5, 8, 9] {
        nodes[index].scope = scarlett_flow::ids::ScopeId::new(1);
    }
    for node in nodes.iter_mut() {
        node.fresh_workspace = true;
    }
    nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2)]),
    ];
    for (node, edge) in [(1, 3), (2, 4), (4, 5), (5, 6), (7, 7), (8, 8)] {
        nodes[node].groups = vec![Group::first(vec![EdgeId::new(edge)])];
    }

    let edges = vec![
        edge(0, 0, 1),
        edge(1, 0, 4),
        edge(2, 0, 7),
        edge(3, 1, 2),
        edge(4, 2, 3),
        edge(5, 4, 5),
        edge(6, 5, 6),
        edge(7, 7, 8),
        edge(8, 8, 9),
    ];
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![
            Scope::default(),
            Scope {
                name: "child".into(),
                parent: Some(scarlett_flow::ids::ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0)],
        finish: None,
    };

    let result = check(graph);
    assert!(result.is_ok(), "{result:?}");
    let checked = match result {
        Ok(checked) => checked,
        Err(error) => return Err(error),
    };
    assert_eq!(
        checked.warnings(),
        &[
            Issue::new("ScopeReentry", Some(NodeId::new(3))),
            Issue::new("ScopeReentry", Some(NodeId::new(6))),
        ]
    );
    Ok(())
}
