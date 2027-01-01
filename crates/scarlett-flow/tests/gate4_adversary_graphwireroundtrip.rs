use scarlett_flow::{
    check,
    graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, Permission, Retry, Rule, Scope},
    ids::NodeId,
};
use serde_json::json;

fn graph() -> Graph {
    let mut nodes = (0..5)
        .map(|i| Node::new(format!("n{i}")))
        .collect::<Vec<_>>();
    nodes[0].kind = "process".into();
    nodes[0].config = std::rc::Rc::new(json!({"command": "echo", "args": ["eu"]}));
    nodes[0].condition = Some("1 == 1".into());
    nodes[0].retry = Retry {
        attempts: 4,
        initial_ms: 25,
        factor: 3,
        max_ms: 500,
        classes: vec!["timeout".into()],
        accept_partial: true,
        on_failure: false,
        on_timeout: true,
        jitter: false,
    };
    nodes[0].fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(4)),
        max_parallel: 3,
        fail_fast: true,
    });
    nodes[0].splice = Permission::Append;
    nodes[1].join = Join::Any;
    nodes[1].scope = scarlett_flow::ids::ScopeId::new(1);
    nodes[1].splice = Permission::ReplaceOwn;
    nodes[2].scope = scarlett_flow::ids::ScopeId::new(2);
    nodes[2].join = Join::Any;
    nodes[2].splice = Permission::ReplacePending;
    nodes[3].scope = scarlett_flow::ids::ScopeId::new(3);
    nodes[3].join = Join::Any;
    nodes[3].splice = Permission::Deny;
    nodes[4].scope = scarlett_flow::ids::ScopeId::new(4);
    nodes[1].fresh_workspace = true;
    nodes[2].fresh_workspace = true;
    nodes[3].fresh_workspace = true;
    nodes[4].fresh_workspace = true;
    nodes[0].groups = vec![Group {
        tiers: vec![scarlett_flow::graph::Tier {
            rule: Rule::WeightedRandom,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: true,
    }];
    nodes[1].groups = vec![Group::first(vec![EdgeId::new(2), EdgeId::new(3)])];
    nodes[2].groups = vec![Group::first(vec![EdgeId::new(4), EdgeId::new(5)])];
    nodes[3].groups = vec![Group::first(vec![EdgeId::new(6), EdgeId::new(7)])];
    let mut edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(2)),
        Edge::new(EdgeId::new(3), NodeId::new(1), NodeId::new(3)),
        Edge::new(EdgeId::new(4), NodeId::new(2), NodeId::new(4)),
        Edge::new(EdgeId::new(5), NodeId::new(2), NodeId::new(3)),
        Edge::new(EdgeId::new(6), NodeId::new(3), NodeId::new(1)),
        Edge::new(EdgeId::new(7), NodeId::new(3), NodeId::new(4)),
    ];
    edges[0].when = Some("input.ready".into());
    edges[0].map = Some("input.payload".into());
    edges[0].weight = 9;
    edges[1].when = Some("input.fallback".into());
    edges[1].weight = 2;
    edges[2].when = Some("input.secondary".into());
    edges[4].when = Some("input.next".into());
    edges[6].when = Some("input.loop".into());
    edges[3].rank = Some("input.rank".into());
    edges[6].back = true;
    edges[4].restart = true;
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: (0..5).map(|i| Scope {
            name: format!("s{i}"),
            parent: if i == 0 { None } else { Some(scarlett_flow::ids::ScopeId::new(0)) },
        }).collect(),
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(4)),
    }
}

#[test]
fn graph_wire_roundtrip_preserves_checked_meaning_and_digest(
) -> Result<(), Box<dyn std::error::Error>> {
    assert!(Retry::default().on_failure);
    assert!(Retry::default().on_timeout);
    assert!(Retry::default().jitter);
    let original = graph();
    let wire = serde_json::to_vec(&original)?;
    let before = match check(serde_json::from_slice(&wire)?) {
        Ok(value) => value,
        Err(issues) => {
            return Err(std::io::Error::other(format!("fixture is valid: {issues:?}")).into())
        }
    };
    let decoded: Graph = serde_json::from_slice(&wire)?;
    let after = match check(serde_json::from_slice(&wire)?) {
        Ok(value) => value,
        Err(issues) => {
            return Err(
                std::io::Error::other(format!("roundtrip remains valid: {issues:?}")).into(),
            )
        }
    };
    assert_eq!(decoded, original);
    assert_eq!(after.graph(), before.graph());
    assert_eq!(after.digest(), before.digest());
    assert_eq!(after.warnings(), before.warnings());
    Ok(())
}

#[test]
fn deserialized_corrupt_edge_reference_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let wire = serde_json::to_vec(&graph())?;
    let mut decoded: Graph = serde_json::from_slice(&wire)?;
    decoded.nodes[2].groups[0].tiers[0].edges[0] = EdgeId::new(99);
    let issues = match check(decoded) {
        Ok(_) => {
            return Err(std::io::Error::other("corrupt reference must not be accepted").into())
        }
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "UnknownEdge"));
    Ok(())
}
