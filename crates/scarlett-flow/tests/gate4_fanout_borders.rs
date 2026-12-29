use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Fanout, Graph, Group, Join, Node, NodeId};

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(
        scarlett_flow::ids::EdgeId::new(id),
        NodeId::new(from),
        NodeId::new(to),
    )
}

fn node(name: &str) -> Node {
    Node::new(name)
}

fn fanout_graph(nodes: Vec<Node>, edges: Vec<Edge>, fanout: Fanout) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = nodes;
    graph.edges = edges;
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(graph.nodes.len() as u32 - 1));
    graph.nodes[0].fanout = Some(fanout);
    graph
}

fn wire(graph: &mut Graph, source: u32, edge_ids: &[u32]) {
    if !edge_ids.is_empty() {
        graph.nodes[source as usize].groups = vec![Group::first(
            edge_ids
                .iter()
                .copied()
                .map(scarlett_flow::ids::EdgeId::new)
                .collect(),
        )];
    }
}

#[test]
fn nested_fanout_region_is_valid() {
    let mut outer = node("outer");
    outer.fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(4)),
        max_parallel: 2,
        fail_fast: true,
    });
    let mut inner = node("inner");
    inner.fanout = Some(Fanout {
        items: "input.nested".into(),
        until: Some(NodeId::new(3)),
        max_parallel: 1,
        fail_fast: false,
    });
    let mut graph = fanout_graph(
        vec![
            outer,
            node("body"),
            inner,
            node("inner_exit"),
            node("finish"),
        ],
        vec![edge(0, 0, 1), edge(1, 1, 2), edge(2, 2, 3), edge(3, 3, 4)],
        Fanout {
            items: "input.items".into(),
            until: Some(NodeId::new(4)),
            max_parallel: 2,
            fail_fast: true,
        },
    );
    graph.nodes[0].join = Join::Any;
    graph.nodes[2].join = Join::Any;
    graph.nodes[2].fanout = Some(Fanout {
        items: "input.nested".into(),
        until: Some(NodeId::new(3)),
        max_parallel: 1,
        fail_fast: false,
    });
    wire(&mut graph, 0, &[0]);
    wire(&mut graph, 1, &[1]);
    wire(&mut graph, 2, &[2]);
    wire(&mut graph, 3, &[3]);

    assert!(check(graph).is_ok());
}

#[test]
fn loop_back_escaping_fanout_region_is_rejected() {
    let mut graph = fanout_graph(
        vec![node("fan"), node("body"), node("exit"), node("outside")],
        vec![
            edge(0, 0, 1),
            edge(1, 1, 2),
            edge(2, 2, 3),
            edge(3, 3, 1),
        ],
        Fanout {
            items: "input.items".into(),
            until: Some(NodeId::new(2)),
            max_parallel: 1,
            fail_fast: false,
        },
    );
    graph.finish = Some(NodeId::new(3));
    graph.edges[3].back = true;
    graph.nodes[1].join = Join::Any;
    graph.nodes[2].join = Join::Any;
    graph.nodes[3].join = Join::Any;
    wire(&mut graph, 0, &[0]);
    wire(&mut graph, 1, &[1]);
    wire(&mut graph, 2, &[2]);
    wire(&mut graph, 3, &[3]);

    let errors = check(graph).expect_err("fanout border escape must fail validation");
    assert!(
        errors.iter().any(|issue| issue.code == "InvalidRegion"),
        "{errors:?}"
    );
}

#[test]
fn fanout_can_copy_a_single_node_region() {
    let mut graph = fanout_graph(
        vec![node("fan"), node("finish")],
        vec![edge(0, 0, 1)],
        Fanout {
            items: "input.items".into(),
            until: Some(NodeId::new(1)),
            max_parallel: 1,
            fail_fast: false,
        },
    );
    wire(&mut graph, 0, &[0]);

    graph.nodes[0].join = Join::Any;
    let result = check(graph);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn fanout_run_on_cancel_is_a_warning() {
    let mut graph = fanout_graph(
        vec![node("fan"), node("finish")],
        vec![edge(0, 0, 1)],
        Fanout {
            items: "input.items".into(),
            until: Some(NodeId::new(1)),
            max_parallel: 1,
            fail_fast: false,
        },
    );
    graph.nodes[0].join = Join::Any;
    graph.nodes[0].run_on_cancel = true;
    wire(&mut graph, 0, &[0]);

    let checked = check(graph).expect("run_on_cancel on fanout remains admissible");
    assert!(
        checked
            .warnings()
            .iter()
            .any(|issue| issue.code == "FanoutCleanup")
    );
}
