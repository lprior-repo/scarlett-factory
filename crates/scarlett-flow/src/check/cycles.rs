#![forbid(unsafe_code)]

use petgraph::algo::kosaraju_scc;
use petgraph::graph::NodeIndex;
use petgraph::visit::EdgeRef;

use super::Issue;
use super::topology;
use crate::graph::{Graph, Join};
use crate::ids::NodeId;

pub(super) fn inspect(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
    require_explicit_budget: bool,
) {
    let ordinary = topology::network(graph, false);
    for component in kosaraju_scc(&ordinary) {
        if is_cyclic(&ordinary, &component) {
            errors.push(Issue::new(
                "UnmarkedCycle",
                component
                    .first()
                    .map(|node| NodeId::new(node.index() as u32)),
            ));
        }
    }

    let network = topology::network(graph, true);
    let components = kosaraju_scc(&network);
    let mut component_of = vec![usize::MAX; graph.nodes.len()];
    for (component, nodes) in components.iter().enumerate() {
        for &node in nodes {
            if node.index() < component_of.len() {
                component_of[node.index()] = component;
            }
        }
    }

    for (component, nodes) in components.iter().enumerate() {
        if !is_cyclic(&network, nodes) {
            continue;
        }
        let marked = graph.edges.iter().any(|edge| {
            edge.back
                && edge.from.as_usize() < component_of.len()
                && edge.to.as_usize() < component_of.len()
                && component_of[edge.from.as_usize()] == component
                && component_of[edge.to.as_usize()] == component
        });
        if !marked {
            errors.push(Issue::new(
                "UnmarkedCycle",
                nodes.first().map(|node| NodeId::new(node.index() as u32)),
            ));
            continue;
        }
        for &node_index in nodes {
            let node = &graph.nodes[node_index.index()];
            if node.max_firings == 0
                || (require_explicit_budget && !node.budget_explicit && node.max_firings == 1)
            {
                errors.push(Issue::new(
                    "LoopBudget",
                    Some(NodeId::new(node_index.index() as u32)),
                ));
            }
        }
    }

    for edge in graph.edges.iter().filter(|edge| edge.back) {
        if edge.to.as_usize() < graph.nodes.len()
            && graph.nodes[edge.to.as_usize()].join != Join::Any
        {
            errors.push(Issue::new("LoopJoin", Some(edge.to)));
        }
    }

    let mut warned = vec![false; graph.nodes.len()];
    for (component, nodes) in components.iter().enumerate() {
        if !is_cyclic(&network, nodes) {
            continue;
        }
        let mut from_loop = vec![false; graph.nodes.len()];
        let mut from_outside = vec![false; graph.nodes.len()];
        let mut queue = std::collections::VecDeque::new();
        for edge in network.edge_references() {
            let source = edge.source().index();
            let target = edge.target().index();
            if source < component_of.len()
                && target < component_of.len()
                && component_of[source] == component
                && component_of[target] != component
                && !from_loop[target]
            {
                from_loop[target] = true;
                queue.push_back(edge.target());
            }
        }
        while let Some(node) = queue.pop_front() {
            for edge in network.edges(node) {
                let target = edge.target();
                if component_of[target.index()] != component && !from_loop[target.index()] {
                    from_loop[target.index()] = true;
                    queue.push_back(target);
                }
            }
        }
        for &entry in &graph.entries {
            if entry.as_usize() < component_of.len() && component_of[entry.as_usize()] != component
            {
                from_outside[entry.as_usize()] = true;
                queue.push_back(NodeIndex::new(entry.as_usize()));
            }
        }
        for edge in &graph.edges {
            let target = edge.to.as_usize();
            if edge.restart
                && target < component_of.len()
                && component_of[target] != component
                && !from_outside[target]
            {
                from_outside[target] = true;
                queue.push_back(NodeIndex::new(target));
            }
        }
        while let Some(node) = queue.pop_front() {
            for edge in network.edges(node) {
                let target = edge.target();
                if component_of[target.index()] != component && !from_outside[target.index()] {
                    from_outside[target.index()] = true;
                    queue.push_back(target);
                }
            }
        }
        for index in 0..graph.nodes.len() {
            if warned[index] || component_of[index] == component || !from_loop[index] {
                continue;
            }
            let mut has_loop_input = false;
            let mut has_external_input = false;
            for edge in network.edges_directed(NodeIndex::new(index), petgraph::Direction::Incoming)
            {
                let source = edge.source().index();
                let loop_edge = source < component_of.len()
                    && (component_of[source] == component || from_loop[source]);
                let external_edge = source < component_of.len()
                    && component_of[source] != component
                    && from_outside[source];
                if (loop_edge && has_external_input) || (external_edge && has_loop_input) {
                    warned[index] = true;
                    warnings.push(Issue::new("MixedLoopJoin", Some(NodeId::new(index as u32))));
                    break;
                }
                has_loop_input |= loop_edge;
                has_external_input |= external_edge;
            }
        }
    }
}

fn is_cyclic<N, E>(graph: &petgraph::graph::DiGraph<N, E>, nodes: &[NodeIndex]) -> bool {
    if nodes.len() > 1 {
        return true;
    }
    nodes
        .first()
        .is_some_and(|node| graph.edges(*node).any(|edge| edge.target() == *node))
}
