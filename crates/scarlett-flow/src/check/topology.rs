use petgraph::algo::has_path_connecting;
use petgraph::graph::{Graph as DirectedGraph, NodeIndex};

use crate::graph::Graph;
use crate::ids::{EdgeId, NodeId};

use super::Issue;

pub(super) fn network(graph: &Graph, include_back: bool) -> DirectedGraph<(), EdgeId> {
    let node_total = graph.nodes.len();
    let edge_total = graph.edges.len();
    assert!(node_total <= graph.nodes.capacity());
    assert!(edge_total <= graph.edges.capacity());
    let mut flow: DirectedGraph<(), EdgeId> = DirectedGraph::with_capacity(node_total, edge_total);
    for node_offset in 0..node_total {
        assert!(node_offset < node_total);
        flow.add_node(());
    }
    assert_eq!(flow.node_count(), node_total);
    let mut visited = 0usize;
    for edge_offset in 0..edge_total {
        assert!(edge_offset < edge_total);
        visited = visited.saturating_add(1);
        let Some(edge) = graph.edges.get(edge_offset) else {
            continue;
        };
        if edge.restart {
            continue;
        }
        if !include_back {
            if edge.back {
                continue;
            }
        }
        let Some(from) = node_index(&flow, edge.from) else {
            assert!(edge.from.as_usize() >= flow.node_count());
            continue;
        };
        let Some(to) = node_index(&flow, edge.to) else {
            assert!(edge.to.as_usize() >= flow.node_count());
            continue;
        };
        assert!(from.index() < flow.node_count());
        assert!(to.index() < flow.node_count());
        flow.add_edge(from, to, edge.id);
        assert!(flow.edge_count() <= edge_total);
    }
    assert_eq!(visited, edge_total);
    assert_eq!(flow.node_count(), node_total);
    assert!(flow.edge_count() <= edge_total);
    flow
}

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let initial_errors = errors.len();
    assert!(initial_errors <= errors.capacity());
    let forward = network(graph, false);
    assert!(forward.node_count() <= graph.nodes.len());
    inspect_entries(graph, errors);
    inspect_back_edges(graph, &forward, errors);
    inspect_finish(graph, errors);
    assert!(errors.len() >= initial_errors);
    let maximum = initial_errors
        .saturating_add(graph.edges.len())
        .saturating_add(graph.edges.len())
        .saturating_add(1);
    assert!(errors.len() <= maximum);
}

fn inspect_entries(graph: &Graph, errors: &mut Vec<Issue>) {
    let initial_errors = errors.len();
    assert!(initial_errors <= errors.capacity());
    assert!(graph.entries.len() <= graph.entries.capacity());
    let mut entries = Vec::new();
    let mut entry_visits = 0usize;
    for entry_offset in 0..graph.entries.len() {
        assert!(entry_offset < graph.entries.len());
        entry_visits = entry_visits.saturating_add(1);
        let Some(entry) = graph.entries.get(entry_offset).copied() else {
            continue;
        };
        if entry.as_usize() < graph.nodes.len() {
            entries.push(entry);
        }
    }
    assert_eq!(entry_visits, graph.entries.len());
    assert!(entries.len() <= graph.entries.len());
    let mut edge_visits = 0usize;
    for edge_offset in 0..graph.edges.len() {
        assert!(edge_offset < graph.edges.len());
        edge_visits = edge_visits.saturating_add(1);
        let Some(edge) = graph.edges.get(edge_offset) else {
            continue;
        };
        if edge.back {
            continue;
        }
        if edge.restart {
            continue;
        }
        let entry_present = entries
            .iter()
            .take(entries.len())
            .any(|entry| entry == &edge.to);
        if entry_present {
            push_once(errors, "IncomingEntry", Some(edge.to));
        }
    }
    assert_eq!(edge_visits, graph.edges.len());
    assert!(errors.len() >= initial_errors);
    assert!(errors.len() <= initial_errors.saturating_add(graph.edges.len()));
}

fn inspect_back_edges(graph: &Graph, forward: &DirectedGraph<(), EdgeId>, errors: &mut Vec<Issue>) {
    let initial_errors = errors.len();
    assert!(initial_errors <= errors.capacity());
    assert!(forward.node_count() <= graph.nodes.len());
    let mut edge_visits = 0usize;
    for edge_offset in 0..graph.edges.len() {
        assert!(edge_offset < graph.edges.len());
        edge_visits = edge_visits.saturating_add(1);
        let Some(edge) = graph.edges.get(edge_offset) else {
            continue;
        };
        if !edge.back {
            continue;
        }
        if edge.restart {
            continue;
        }
        let Some(source) = node_index(forward, edge.from) else {
            assert!(edge.from.as_usize() >= forward.node_count());
            continue;
        };
        let Some(target) = node_index(forward, edge.to) else {
            assert!(edge.to.as_usize() >= forward.node_count());
            continue;
        };
        assert!(source.index() < forward.node_count());
        assert!(target.index() < forward.node_count());
        if has_path_connecting(forward, target, source, None) {
            continue;
        }
        push_once(errors, "InvalidEdge", Some(edge.from));
    }
    assert_eq!(edge_visits, graph.edges.len());
    assert!(errors.len() >= initial_errors);
    assert!(errors.len() <= initial_errors.saturating_add(graph.edges.len()));
}

fn inspect_finish(graph: &Graph, errors: &mut Vec<Issue>) {
    let initial_errors = errors.len();
    assert!(initial_errors <= errors.capacity());
    let Some(finish) = graph.finish else {
        assert!(graph.finish.is_none());
        assert!(errors.len() >= initial_errors);
        return;
    };
    if finish.as_usize() >= graph.nodes.len() {
        assert!(finish.as_usize() >= graph.nodes.len());
        assert!(errors.len() >= initial_errors);
        return;
    }
    assert!(finish.as_usize() < graph.nodes.len());
    let mut outgoing = false;
    let mut edge_visits = 0usize;
    for edge_offset in 0..graph.edges.len() {
        assert!(edge_offset < graph.edges.len());
        edge_visits = edge_visits.saturating_add(1);
        let Some(edge) = graph.edges.get(edge_offset) else {
            continue;
        };
        if edge.from != finish {
            continue;
        }
        if edge.back {
            continue;
        }
        if edge.restart {
            continue;
        }
        outgoing = true;
    }
    assert_eq!(edge_visits, graph.edges.len());
    assert!(errors.len() >= initial_errors);
    assert!(errors.len() <= initial_errors.saturating_add(1));
    if outgoing {
        push_once(errors, "FinishNotTerminal", Some(finish));
    }
    assert!(errors.len() >= initial_errors);
    assert!(errors.len() <= initial_errors.saturating_add(1));
}

fn node_index(graph: &DirectedGraph<(), EdgeId>, node: NodeId) -> Option<NodeIndex> {
    let index = node.as_usize();
    if index < graph.node_count() {
        let result = NodeIndex::new(index);
        assert!(result.index() < graph.node_count());
        assert_eq!(result.index(), index);
        Some(result)
    } else {
        assert!(index >= graph.node_count());
        None
    }
}

fn push_once(errors: &mut Vec<Issue>, code: &'static str, node: Option<NodeId>) {
    let before = errors.len();
    assert!(before <= errors.capacity());
    let already = errors.iter().take(before).any(|issue| {
        if issue.code != code {
            return false;
        }
        if issue.node != node {
            return false;
        }
        true
    });
    if already {
        assert_eq!(errors.len(), before);
        assert!(errors.len() <= before.saturating_add(1));
        return;
    }
    errors.push(Issue::new(code, node));
    assert_eq!(errors.len(), before.saturating_add(1));
    let last = errors.last();
    assert!(last.is_some());
    if let Some(issue) = last {
        assert_eq!(issue.code, code);
        assert_eq!(issue.node, node);
    }
    assert!(errors.len() <= errors.capacity());
}
