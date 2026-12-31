use petgraph::algo::has_path_connecting;
use petgraph::graph::DiGraph;

use crate::graph::Graph;
use crate::ids::{EdgeId, NodeId};

use super::Issue;

pub(super) fn network(graph: &Graph, include_back: bool) -> DiGraph<(), EdgeId> {
    let mut network = DiGraph::with_capacity(graph.nodes.len(), graph.edges.len());
    let nodes: Vec<_> = (0..graph.nodes.len())
        .map(|_| network.add_node(()))
        .collect();
    for edge in &graph.edges {
        if edge.restart || (!include_back && edge.back) {
            continue;
        }
        let Some(from) = nodes.get(edge.from.as_usize()).copied() else {
            continue;
        };
        let Some(to) = nodes.get(edge.to.as_usize()).copied() else {
            continue;
        };
        network.add_edge(from, to, edge.id);
    }
    network
}

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let forward = network(graph, false);
    let entries: Vec<NodeId> = graph
        .entries
        .iter()
        .copied()
        .filter(|entry| entry.as_usize() < graph.nodes.len())
        .collect();

    for edge in &graph.edges {
        if !edge.back && !edge.restart && entries.contains(&edge.to) {
            push_once(errors, "IncomingEntry", Some(edge.to));
        }
    }

    for edge in &graph.edges {
        if !edge.back || edge.restart {
            continue;
        }
        let Some(source) = node_index(&forward, edge.from) else {
            continue;
        };
        let Some(target) = node_index(&forward, edge.to) else {
            continue;
        };
        if !has_path_connecting(&forward, target, source, None) {
            push_once(errors, "InvalidEdge", Some(edge.from));
        }
    }

    if let Some(finish) = graph.finish {
        if finish.as_usize() < graph.nodes.len()
            && graph
                .edges
                .iter()
                .any(|edge| edge.from == finish && !edge.back && !edge.restart)
        {
            push_once(errors, "FinishNotTerminal", Some(finish));
        }
    }
}

fn node_index(graph: &DiGraph<(), EdgeId>, node: NodeId) -> Option<petgraph::graph::NodeIndex> {
    let index = node.as_usize();
    (index < graph.node_count()).then(|| petgraph::graph::NodeIndex::new(index))
}

fn push_once(errors: &mut Vec<Issue>, code: &'static str, node: Option<NodeId>) {
    if !errors
        .iter()
        .any(|issue| issue.code == code && issue.node == node)
    {
        errors.push(Issue::new(code, node));
    }
}
