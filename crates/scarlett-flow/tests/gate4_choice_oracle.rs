use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

struct Family {
    graph: Graph,
    terminal: NodeId,
    choice_groups: Vec<Vec<Vec<EdgeId>>>,
}

fn add_node(graph: &mut Graph, name: String, join: Join) -> NodeId {
    let id = NodeId::new(graph.nodes.len() as u32);
    let mut node = Node::new(name);
    node.join = join;
    graph.nodes.push(node);
    id
}
fn add_edge(graph: &mut Graph, from: NodeId, to: NodeId) -> EdgeId {
    let id = EdgeId::new(graph.edges.len() as u32);
    graph.edges.push(Edge::new(id, from, to));
    id
}
fn family(choice_count: usize, forwarding: bool, independent_count: usize) -> Family {
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: Vec::new(),
        edges: Vec::new(),
        scopes: vec![Default::default()],
        entries: Vec::new(),
        finish: None,
    };
    let terminal = add_node(&mut graph, "terminal".to_owned(), Join::Quorum(1));
    let mut choice_groups = Vec::new();
    for choice in 0..choice_count {
        let source = add_node(&mut graph, format!("choice_{choice}"), Join::All);
        graph.entries.push(source);
        let merge = add_node(&mut graph, format!("merge_{choice}"), Join::Any);
        let mut arms = Vec::new();
        for arm in 0..2 {
            if forwarding {
                let forward = add_node(&mut graph, format!("forward_{choice}_{arm}"), Join::All);
                let selected = add_edge(&mut graph, source, forward);
                let onward = add_edge(&mut graph, forward, merge);
                graph.nodes[forward.as_usize()]
                    .groups
                    .push(Group::first(vec![onward]));
                arms.push(selected);
            } else {
                arms.push(add_edge(&mut graph, source, merge));
            }
        }
        graph.edges[arms[0].as_usize()].when = Some(format!("params.arm_{choice}_0"));
        graph.edges[arms[1].as_usize()].when = Some(format!("params.arm_{choice}_1"));
        graph.nodes[source.as_usize()]
            .groups
            .push(Group::first(arms.iter().copied().collect()));
        let first = add_edge(&mut graph, merge, terminal);
        let second = add_edge(&mut graph, merge, terminal);
        graph.nodes[merge.as_usize()]
            .groups
            .extend([Group::first(vec![first]), Group::first(vec![second])]);
        choice_groups.push(vec![arms]);
    }
    for independent in 0..independent_count {
        let source = add_node(&mut graph, format!("independent_{independent}"), Join::All);
        graph.entries.push(source);
        let edge = add_edge(&mut graph, source, terminal);
        graph.nodes[source.as_usize()]
            .groups
            .push(Group::first(vec![edge]));
    }
    graph.finish = Some(terminal);
    Family {
        graph,
        terminal,
        choice_groups,
    }
}
fn shared_root_graph(quorum: u32) -> Graph {
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: Vec::new(),
        edges: Vec::new(),
        scopes: vec![Default::default()],
        entries: Vec::new(),
        finish: None,
    };
    let root = add_node(&mut graph, "root".to_owned(), Join::All);
    let a0 = add_node(&mut graph, "a0".to_owned(), Join::All);
    let a1 = add_node(&mut graph, "a1".to_owned(), Join::All);
    let b0 = add_node(&mut graph, "b0".to_owned(), Join::All);
    let b1 = add_node(&mut graph, "b1".to_owned(), Join::All);
    let m0 = add_node(&mut graph, "m0".to_owned(), Join::All);
    let m1 = add_node(&mut graph, "m1".to_owned(), Join::All);
    let terminal = add_node(&mut graph, "terminal".to_owned(), Join::Quorum(quorum));
    graph.entries.push(root);
    let a0_edge = add_edge(&mut graph, root, a0);
    let a1_edge = add_edge(&mut graph, root, a1);
    let b0_edge = add_edge(&mut graph, root, b0);
    let b1_edge = add_edge(&mut graph, root, b1);
    for (edge, name) in [
        (a0_edge, "params.a0"),
        (a1_edge, "params.a1"),
        (b0_edge, "params.b0"),
        (b1_edge, "params.b1"),
    ] {
        graph.edges[edge.as_usize()].when = Some(name.to_owned());
    }
    graph.nodes[root.as_usize()].groups = vec![
        Group::first(vec![a0_edge, a1_edge]),
        Group::first(vec![b0_edge, b1_edge]),
    ];
    let a0_m0 = add_edge(&mut graph, a0, m0);
    let a1_m1 = add_edge(&mut graph, a1, m1);
    let b0_m0 = add_edge(&mut graph, b0, m0);
    let b1_m1 = add_edge(&mut graph, b1, m1);
    for (node, edge) in [(a0, a0_m0), (a1, a1_m1), (b0, b0_m0), (b1, b1_m1)] {
        graph.nodes[node.as_usize()]
            .groups
            .push(Group::first(vec![edge]));
    }
    let m0_terminal = add_edge(&mut graph, m0, terminal);
    let m1_terminal = add_edge(&mut graph, m1, terminal);
    graph.nodes[m0.as_usize()]
        .groups
        .push(Group::first(vec![m0_terminal]));
    graph.nodes[m1.as_usize()]
        .groups
        .push(Group::first(vec![m1_terminal]));
    graph.finish = Some(terminal);
    graph
}
fn reaches_terminal(family: &Family, arms: &[usize]) -> usize {
    let graph = &family.graph;
    let mut selected = vec![false; graph.edges.len()];
    for (choice, groups) in family.choice_groups.iter().enumerate() {
        selected[groups[0][arms[choice]].as_usize()] = true;
    }
    for node in &graph.nodes {
        for group in &node.groups {
            if group.tiers.len() == 1 && group.tiers[0].edges.len() == 1 {
                selected[group.tiers[0].edges[0].as_usize()] = true;
            }
        }
    }
    let mut reached = vec![false; graph.nodes.len()];
    let mut pending = graph.entries.iter().copied().collect::<Vec<_>>();
    while let Some(node) = pending.pop() {
        if reached[node.as_usize()] {
            continue;
        }
        reached[node.as_usize()] = true;
        for edge in &graph.edges {
            if edge.from == node && selected[edge.id.as_usize()] {
                pending.push(edge.to);
            }
        }
    }
    graph
        .edges
        .iter()
        .filter(|edge| edge.to == family.terminal && reached[edge.from.as_usize()])
        .count()
}
fn oracle_accepts(family: &Family, quorum: usize) -> bool {
    let choices = family.choice_groups.len();
    (0..(1usize << choices)).any(|mask| {
        let arms = (0..choices)
            .map(|choice| (mask >> choice) & 1)
            .collect::<Vec<_>>();
        reaches_terminal(family, &arms) >= quorum
    })
}

#[test]
fn choice_quorum_check_matches_independent_arm_enumeration() {
    for choice_count in 2..=3 {
        for forwarding in [false, true] {
            for independent_count in 0..=2 {
                let base = family(choice_count, forwarding, independent_count);
                let incoming = base
                    .graph
                    .edges
                    .iter()
                    .filter(|edge| edge.to == base.terminal)
                    .count();
                for quorum in 1..=incoming + 1 {
                    let mut candidate = family(choice_count, forwarding, independent_count).graph;
                    candidate.nodes[base.terminal.as_usize()].join = Join::Quorum(quorum as u32);
                    let expected = oracle_accepts(&base, quorum);
                    assert_eq!(
                        check(candidate).is_ok(),
                        expected,
                        "choices={choice_count} forwarding={forwarding} independent={independent_count} quorum={quorum}"
                    );
                }
            }
        }
    }
}

#[test]
fn empty_choice_family_matches_independent_arm_enumeration() {
    let base = family(0, false, 0);
    let expected = oracle_accepts(&base, 1);
    assert_eq!(check(base.graph).is_ok(), expected);
}

#[test]
fn shared_root_choices_cannot_satisfy_two_correlated_merges() {
    let impossible = check(shared_root_graph(2)).expect_err("correlated choices cannot reach both merges");
    assert!(
        impossible
            .iter()
            .any(|issue| issue.code == "ImpossibleJoin")
    );
    assert!(check(shared_root_graph(1)).is_ok());
}
