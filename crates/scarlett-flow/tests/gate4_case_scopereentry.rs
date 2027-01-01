use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope, ScopeId};
use scarlett_flow::Issue;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn scopes() -> Vec<Scope> {
    vec![
        Scope::default(),
        Scope {
            name: "child".to_owned(),
            parent: Some(ScopeId::new(0)),
        },
    ]
}

fn graph(nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: scopes(),
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

fn warning_nodes(warnings: &[Issue]) -> Vec<NodeId> {
    warnings
        .iter()
        .filter(|issue| issue.code == "ScopeReentry")
        .filter_map(|issue| issue.node)
        .collect()
}

#[test]
fn scope_reentry_warns_for_a_feasible_a_to_b_to_a_path() -> Result<(), String> {
    let mut nodes = vec![Node::new("a"), Node::new("b"), Node::new("a_again")];
    nodes[0].scope = ScopeId::new(1);
    nodes[0].fresh_workspace = true;
    nodes[2].scope = ScopeId::new(1);
    nodes[2].fresh_workspace = true;
    nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    nodes[1].groups = vec![Group::first(vec![EdgeId::new(1)])];

    let result = check(graph(nodes, vec![edge(0, 0, 1), edge(1, 1, 2)]));
    assert!(result.is_ok(), "{result:?}");
    let checked = result.map_err(|error| format!("{error:?}"))?;

    assert_eq!(warning_nodes(checked.warnings()), vec![NodeId::new(2)]);
    Ok(())
}

#[test]
fn parallel_a_to_b_and_a_to_a_siblings_do_not_make_reentry_warning() -> Result<(), String> {
    let mut nodes = vec![Node::new("a"), Node::new("b"), Node::new("a_again")];
    nodes[0].scope = ScopeId::new(1);
    nodes[0].fresh_workspace = true;
    nodes[2].scope = ScopeId::new(1);
    nodes[2].fresh_workspace = true;
    nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];

    let result = check(graph(nodes, vec![edge(0, 0, 1), edge(1, 0, 2)]));
    assert!(result.is_ok(), "{result:?}");
    let checked = result.map_err(|error| format!("{error:?}"))?;

    assert!(checked.warnings().is_empty());
    Ok(())
}

#[test]
fn reentry_warning_is_at_cross_scope_source_and_not_unrelated_sibling() -> Result<(), String> {
    let mut nodes = vec![
        Node::new("a"),
        Node::new("b"),
        Node::new("a_again"),
        Node::new("other"),
    ];
    nodes[0].scope = ScopeId::new(1);
    nodes[0].fresh_workspace = true;
    nodes[2].scope = ScopeId::new(1);
    nodes[2].fresh_workspace = true;
    let mut to_middle = edge(0, 0, 1);
    to_middle.when = Some("true".to_owned());
    nodes[0].groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(2)])];
    nodes[1].groups = vec![Group::first(vec![EdgeId::new(1)])];

    let result = check(graph(nodes, vec![to_middle, edge(1, 1, 2), edge(2, 0, 3)]));
    assert!(result.is_ok(), "{result:?}");
    let checked = result.map_err(|error| format!("{error:?}"))?;
    assert_eq!(
        checked.warnings(),
        &[Issue::new("ScopeReentry", Some(NodeId::new(2)))]
    );
    Ok(())
}
