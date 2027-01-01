use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node};
use scarlett_flow::ids::NodeId;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn asymmetric_graph(quorum: u32) -> Graph {
    let mut root = Node::new("root");
    root.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];

    let mut wide = Node::new("wide");
    wide.groups = vec![
        Group::first(vec![EdgeId::new(2)]),
        Group::first(vec![EdgeId::new(3)]),
    ];

    let mut narrow = Node::new("narrow");
    narrow.groups = vec![Group::first(vec![EdgeId::new(4)])];

    let mut terminal = Node::new("terminal");
    terminal.join = Join::Quorum(quorum);

    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, wide, narrow, terminal],
        edges: vec![
            edge(0, 0, 1),
            edge(1, 0, 2),
            edge(2, 1, 3),
            edge(3, 1, 3),
            edge(4, 2, 3),
        ],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(3)),
        ..Graph::default()
    };
    graph.edges[0].when = Some("params.wide".to_owned());
    graph.edges[1].when = Some("params.narrow".to_owned());
    graph
}

fn root_choice_outputs() -> [usize; 2] {
    [2, 1]
}

#[test]
fn root_choice_exhaustion_accepts_maximum_and_rejects_one_above() {
    let choices = root_choice_outputs();
    let maximum = choices[0].max(choices[1]);

    assert_eq!(choices, [2, 1]);
    assert!(check(asymmetric_graph(maximum as u32)).is_ok());
    assert!(check(asymmetric_graph((maximum + 1) as u32)).is_err());
}
