use scarlett_flow::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope, ScopeId};

fn single_node_graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes.push(Node::new("entry"));
    graph.entries.push(NodeId::new(0));
    graph.finish = Some(NodeId::new(0));
    graph
}

fn path_graph(scopes: &[ScopeId]) -> Graph {
    let mut graph = Graph::default();
    for (index, scope) in scopes.iter().copied().enumerate() {
        let mut node = Node::new(format!("node-{index}"));
        node.scope = scope;
        graph.nodes.push(node);
    }
    for index in 0..scopes.len().saturating_sub(1) {
        let edge_id = EdgeId::new(index as u32);
        graph.edges.push(Edge::new(
            edge_id,
            NodeId::new(index as u32),
            NodeId::new(index as u32 + 1),
        ));
        graph.nodes[index].groups = vec![Group::first(vec![edge_id])];
    }
    if !graph.nodes.is_empty() {
        graph.entries.push(NodeId::new(0));
        graph.finish = Some(NodeId::new((graph.nodes.len() - 1) as u32));
    }
    graph
}

fn has_code(
    result: Result<scarlett_flow::CheckedGraph, Vec<scarlett_flow::Issue>>,
    code: &str,
) -> bool {
    result
        .err()
        .is_some_and(|issues| issues.iter().any(|issue| issue.code == code))
}

#[test]
fn missing_root_entry_is_rejected() {
    let mut graph = single_node_graph();
    graph.entries.clear();

    assert!(has_code(check(graph), "MissingEntry"));
}

#[test]
fn duplicate_root_entry_is_rejected() {
    let mut graph = single_node_graph();
    graph.entries.push(NodeId::new(0));

    assert!(has_code(check(graph), "DuplicateEntry"));
}

#[test]
fn invalid_scope_parent_is_rejected() {
    let mut graph = single_node_graph();
    graph.scopes.push(Scope {
        name: "child".to_owned(),
        parent: Some(ScopeId::new(9)),
    });
    graph.nodes[0].scope = ScopeId::new(1);

    assert!(has_code(check(graph), "UnknownScope"));
}

#[test]
fn nested_scope_cycle_is_rejected() {
    let mut graph = single_node_graph();
    graph.scopes = vec![
        Scope {
            name: "root".to_owned(),
            parent: None,
        },
        Scope {
            name: "one".to_owned(),
            parent: Some(ScopeId::new(2)),
        },
        Scope {
            name: "two".to_owned(),
            parent: Some(ScopeId::new(1)),
        },
    ];

    assert!(has_code(check(graph), "InvalidScope"));
}

#[test]
fn sibling_scopes_are_valid() -> Result<(), Vec<scarlett_flow::Issue>> {
    let mut graph = path_graph(&[ScopeId::new(1), ScopeId::new(2)]);
    graph.scopes = vec![
        Scope {
            name: "root".to_owned(),
            parent: None,
        },
        Scope {
            name: "left".to_owned(),
            parent: Some(ScopeId::new(0)),
        },
        Scope {
            name: "right".to_owned(),
            parent: Some(ScopeId::new(0)),
        },
    ];

    let checked = check(graph)?;
    assert!(checked.warnings().is_empty());
    Ok(())
}

#[test]
fn reentering_a_scope_after_leaving_warns() -> Result<(), Vec<scarlett_flow::Issue>> {
    let mut graph = path_graph(&[ScopeId::new(1), ScopeId::new(0), ScopeId::new(1)]);
    graph.nodes[0].fresh_workspace = true;
    graph.nodes[2].fresh_workspace = true;
    graph.scopes.push(Scope {
        name: "child".to_owned(),
        parent: Some(ScopeId::new(0)),
    });

    let checked = check(graph)?;
    assert!(checked
        .warnings()
        .iter()
        .any(|issue| issue.code == "ScopeReentry"));
    Ok(())
}

#[test]
fn consecutive_nodes_in_one_scope_do_not_warn() -> Result<(), Vec<scarlett_flow::Issue>> {
    let mut graph = path_graph(&[ScopeId::new(1), ScopeId::new(1), ScopeId::new(1)]);
    graph.scopes.push(Scope {
        name: "child".to_owned(),
        parent: Some(ScopeId::new(0)),
    });

    let checked = check(graph)?;
    assert!(!checked
        .warnings()
        .iter()
        .any(|issue| issue.code == "ScopeReentry"));
    Ok(())
}
