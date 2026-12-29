use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Permission};

fn graph() -> Graph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut graph = Graph::default();
    graph.nodes = vec![source, Node::new("target")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

fn digest(graph: Graph) -> [u8; 32] {
    check(graph).expect("fixture graph is valid").digest()
}

fn assert_digest_changes(mutate: impl FnOnce(&mut Graph)) {
    let baseline = graph();
    let expected = digest(baseline.clone());
    let mut changed = baseline;
    mutate(&mut changed);
    assert_ne!(expected, digest(changed));
}

#[test]
fn retry_semantics_are_digest_inputs() {
    assert_digest_changes(|g| g.nodes[0].retry.accept_partial = true);
    assert_digest_changes(|g| g.nodes[0].retry.classes = vec!["network".to_owned()]);
    assert_digest_changes(|g| g.nodes[0].retry.on_failure = false);
    assert_digest_changes(|g| g.nodes[0].retry.on_timeout = false);
    assert_digest_changes(|g| g.nodes[0].retry.jitter = false);
}

#[test]
fn cancellation_semantics_are_digest_inputs() {
    assert_digest_changes(|g| g.nodes[0].run_on_cancel = true);
    assert_digest_changes(|g| g.nodes[0].tolerates_failure = true);
    assert_digest_changes(|g| g.nodes[0].cancel_group = Some("cleanup".to_owned()));
}

#[test]
fn execution_limits_and_transition_are_digest_inputs() {
    assert_digest_changes(|g| g.nodes[0].timeout_ms = Some(2500));
    assert_digest_changes(|g| g.edges[0].when = Some("input.ready".to_owned()));
}

#[test]
fn routing_policy_and_maps_are_digest_inputs() {
    assert_digest_changes(|g| g.edges[0].rank = Some("input.rank".to_owned()));
    assert_digest_changes(|g| g.nodes[0].splice = Permission::Append);
    assert_digest_changes(|g| g.edges[0].map = Some("input.payload".to_owned()));
}
