use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId, Scope};
use scarlett_flow::ids::ScopeId;

fn admitted_graph() -> Graph {
    let mut start = Node::new("start");
    start.fresh_workspace = true;
    start.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut finish = Node::new("finish");
    finish.fresh_workspace = true;
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![start, finish],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope {
            name: "root".to_owned(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn live_graph() -> Result<LiveGraph, Box<dyn std::error::Error>> {
    Ok(LiveGraph::new(
        check(admitted_graph()).map_err(|issues| format!("{issues:?}"))?,
    ))
}

fn nested_growth() -> Growth {
    let mut child = Node::new("nested-child");
    child.fresh_workspace = true;
    child.scope = ScopeId::new(1);
    child.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut grandchild = Node::new("nested-grandchild");
    grandchild.fresh_workspace = true;
    grandchild.scope = ScopeId::new(2);
    grandchild.groups = vec![Group::first(vec![EdgeId::new(3)])];
    Growth {
        scopes: vec![
            Scope {
                name: "child-scope".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
            Scope {
                name: "grandchild-scope".to_owned(),
                parent: Some(ScopeId::new(1)),
            },
        ],
        nodes: vec![child, grandchild],
        edges: vec![
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(1)),
        ],
        ..Growth::default()
    }
}

#[test]
fn growth_accepts_nested_scope_subtree_and_cross_references(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut live = live_graph()?;

    live.grow(nested_growth())
        .map_err(|issues| format!("{issues:?}"))?;

    assert_eq!(live.graph().scopes.len(), 3);
    assert_eq!(live.graph().scopes[1].parent, Some(ScopeId::new(0)));
    assert_eq!(live.graph().scopes[2].parent, Some(ScopeId::new(1)));
    assert_eq!(live.graph().nodes[2].scope, ScopeId::new(1));
    assert_eq!(live.graph().nodes[3].scope, ScopeId::new(2));
    assert_eq!(live.graph().edges[1].from, NodeId::new(0));
    assert_eq!(live.graph().edges[1].to, NodeId::new(2));
    assert_eq!(live.graph().edges[2].from, NodeId::new(2));
    assert_eq!(live.graph().edges[2].to, NodeId::new(3));
    assert_eq!(live.graph().edges[3].from, NodeId::new(3));
    assert_eq!(live.graph().edges[3].to, NodeId::new(1));
    assert_eq!(live.counters(), (4, 4, 3));
    Ok(())
}

#[test]
fn reused_name_in_later_growth_rejects_without_partial_rebinding(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut live = live_graph()?;
    live.grow(nested_growth())
        .map_err(|issues| format!("{issues:?}"))?;
    let before_graph = live.graph().to_owned();
    let before_counters = live.counters();
    let before_active = [
        live.active(NodeId::new(0)),
        live.active(NodeId::new(1)),
        live.active(NodeId::new(2)),
        live.active(NodeId::new(3)),
    ];

    let mut duplicate = Node::new("nested-child");
    duplicate.scope = ScopeId::new(2);
    let result = live.grow(Growth {
        scopes: vec![Scope {
            name: "later-scope".to_owned(),
            parent: Some(ScopeId::new(2)),
        }],
        nodes: vec![
            duplicate,
            Node {
                budget_explicit: false,
                scope: ScopeId::new(3),
                ..Node::new("uncommitted")
            },
        ],
        withdraw_nodes: vec![NodeId::new(3)],
        ..Growth::default()
    });

    assert!(result.is_err());
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        [
            live.active(NodeId::new(0)),
            live.active(NodeId::new(1)),
            live.active(NodeId::new(2)),
            live.active(NodeId::new(3)),
        ],
        before_active
    );
    Ok(())
}
