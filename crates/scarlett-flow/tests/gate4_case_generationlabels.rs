use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

struct Case {
    graph: Graph,
    terminal: NodeId,
    terminal_edges: Vec<EdgeId>,
}

fn node(graph: &mut Graph, name: &str, join: Join) -> NodeId {
    let id = NodeId::new(graph.nodes.len() as u32);
    let mut value = Node::new(name);
    value.join = join;
    graph.nodes.push(value);
    id
}

fn edge(graph: &mut Graph, from: NodeId, to: NodeId) -> EdgeId {
    let id = EdgeId::new(graph.edges.len() as u32);
    graph.edges.push(Edge::new(id, from, to));
    id
}

fn case() -> Case {
    let mut graph = Graph::default();
    let entry = node(&mut graph, "entry", Join::All);
    let left = node(&mut graph, "left", Join::All);
    let right = node(&mut graph, "right", Join::All);
    let common = node(&mut graph, "common", Join::All);
    let left_join = node(&mut graph, "left_join", Join::All);
    let right_join = node(&mut graph, "right_join", Join::All);
    let second = node(&mut graph, "second_choice", Join::Any);
    let second_left = node(&mut graph, "second_left", Join::All);
    let second_right = node(&mut graph, "second_right", Join::All);
    let independent = node(&mut graph, "independent", Join::All);
    let terminal = node(&mut graph, "terminal", Join::Quorum(1));
    graph.entries.push(entry);
    graph.finish = Some(terminal);

    let first_left = edge(&mut graph, entry, left);
    let first_right = edge(&mut graph, entry, right);
    graph.edges[first_left.as_usize()].when = Some("params.first_left".to_owned());
    graph.edges[first_right.as_usize()].when = Some("params.first_right".to_owned());
    graph.nodes[entry.as_usize()]
        .groups
        .push(Group::first(vec![first_left, first_right]));

    let common_edge = edge(&mut graph, entry, common);
    graph.nodes[entry.as_usize()]
        .groups
        .push(Group::first(vec![common_edge]));

    let left_dependency = edge(&mut graph, left, left_join);
    graph.nodes[left.as_usize()]
        .groups
        .push(Group::first(vec![left_dependency]));
    let right_dependency = edge(&mut graph, right, right_join);
    graph.nodes[right.as_usize()]
        .groups
        .push(Group::first(vec![right_dependency]));

    let common_left = edge(&mut graph, common, left_join);
    let common_right = edge(&mut graph, common, right_join);
    graph.nodes[common.as_usize()].groups.extend([
        Group::first(vec![common_left]),
        Group::first(vec![common_right]),
    ]);

    let left_to_second = edge(&mut graph, left_join, second);
    let right_to_second = edge(&mut graph, right_join, second);
    graph.nodes[left_join.as_usize()]
        .groups
        .push(Group::first(vec![left_to_second]));
    graph.nodes[right_join.as_usize()]
        .groups
        .push(Group::first(vec![right_to_second]));

    let second_left_edge = edge(&mut graph, second, second_left);
    let second_right_edge = edge(&mut graph, second, second_right);
    graph.edges[second_left_edge.as_usize()].when = Some("params.second_left".to_owned());
    graph.edges[second_right_edge.as_usize()].when = Some("params.second_right".to_owned());
    graph.nodes[second.as_usize()]
        .groups
        .push(Group::first(vec![second_left_edge, second_right_edge]));

    let terminal_left = edge(&mut graph, second_left, terminal);
    let terminal_right = edge(&mut graph, second_right, terminal);
    graph.nodes[second_left.as_usize()]
        .groups
        .push(Group::first(vec![terminal_left]));
    graph.nodes[second_right.as_usize()]
        .groups
        .push(Group::first(vec![terminal_right]));

    let independent_edge = edge(&mut graph, entry, independent);
    graph.nodes[entry.as_usize()]
        .groups
        .push(Group::first(vec![independent_edge]));
    let independent_terminal = edge(&mut graph, independent, terminal);
    graph.nodes[independent.as_usize()]
        .groups
        .push(Group::first(vec![independent_terminal]));

    Case {
        graph,
        terminal,
        terminal_edges: vec![terminal_left, terminal_right, independent_terminal],
    }
}

fn bounded_terminal_edges(case: &Case, first: usize, second: usize) -> usize {
    let first_join_fires = first < 2;
    let second_join_fires = second < 2 && first_join_fires;
    let selected = match (first, second) {
        (0, 0) if second_join_fires => Some(case.terminal_edges[0]),
        (0, 1) if second_join_fires => Some(case.terminal_edges[1]),
        (1, 0) if second_join_fires => Some(case.terminal_edges[0]),
        (1, 1) if second_join_fires => Some(case.terminal_edges[1]),
        _ => None,
    };
    let independent = case.terminal_edges[2];
    selected
        .into_iter()
        .chain(std::iter::once(independent))
        .filter(|id| case.graph.edges[id.as_usize()].to == case.terminal)
        .count()
}

fn oracle_accepts(case: &Case, quorum: usize) -> bool {
    (0..2).any(|first| (0..2).any(|second| bounded_terminal_edges(case, first, second) >= quorum))
}

#[test]
fn sequential_dependent_all_joins_match_bounded_quorum_enumeration() {
    let base = case();
    for quorum in 1..=case_terminal_count(&base) + 1 {
        let mut candidate = base.graph.clone();
        candidate.nodes[base.terminal.as_usize()].join = Join::Quorum(quorum as u32);
        assert_eq!(
            check(candidate).is_ok(),
            oracle_accepts(&base, quorum),
            "quorum={quorum}"
        );
    }
}

fn case_terminal_count(case: &Case) -> usize {
    case.terminal_edges.len()
}

#[test]
fn sequential_choice_cannot_count_both_incompatible_downstream_arms() {
    let base = case();
    let mut candidate = base.graph.clone();
    candidate.nodes[base.terminal.as_usize()].join = Join::Quorum(3);
    assert!(check(candidate).is_err());
}

#[test]
fn zero_quorum_is_rejected() {
    let base = case();
    let mut candidate = base.graph.clone();
    candidate.nodes[base.terminal.as_usize()].join = Join::Quorum(0);
    assert!(check(candidate).is_err());
}
