use std::collections::{HashMap, HashSet};

use crate::graph::Graph;
use crate::ids::NodeId;
use crate::limits::Limits;

use super::Issue;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let limits = Limits::default();
    if graph.nodes.len() > limits.max_nodes {
        errors.push(Issue::new("NodeLimit", None));
    }
    if graph.edges.len() > limits.max_edges {
        errors.push(Issue::new("EdgeLimit", None));
    }
    if graph.scopes.len() > limits.max_nodes {
        errors.push(Issue::new("ScopeLimit", None));
    }

    let mut node_names = HashMap::with_capacity(graph.nodes.len());
    for (index, node) in graph.nodes.iter().enumerate() {
        if node_names.insert(node.name.as_str(), index).is_some() {
            errors.push(Issue::new("DuplicateNode", Some(NodeId::new(index as u32))));
        }
    }

    let mut edge_ids = HashSet::with_capacity(graph.edges.len());
    for (index, edge) in graph.edges.iter().enumerate() {
        if !edge_ids.insert(edge.id) {
            errors.push(Issue::new("DuplicateEdge", None));
        } else if u64::from(edge.id.get()) != index as u64 {
            errors.push(Issue::new("InvalidEdge", None));
        }
        if edge.from.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", None));
        }
        if edge.to.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", None));
        }
    }

    for scope in &graph.scopes {
        if let Some(parent) = scope.parent {
            if parent.as_usize() >= graph.scopes.len() {
                errors.push(Issue::new("UnknownScope", None));
            }
        }
    }

    for (index, node) in graph.nodes.iter().enumerate() {
        let node_id = NodeId::new(index as u32);
        if node.scope.as_usize() >= graph.scopes.len() {
            errors.push(Issue::new("UnknownScope", Some(node_id)));
        }
        for group in &node.groups {
            for tier in &group.tiers {
                for edge_id in &tier.edges {
                    if edge_id.as_usize() >= graph.edges.len() {
                        errors.push(Issue::new("UnknownEdge", Some(node_id)));
                    }
                }
            }
        }
        if let Some(fanout) = &node.fanout {
            if let Some(until) = fanout.until {
                if until.as_usize() >= graph.nodes.len() {
                    errors.push(Issue::new("UnknownNode", Some(node_id)));
                }
            }
        }
    }

    if graph.entries.is_empty() {
        errors.push(Issue::new("MissingEntry", None));
    }
    let mut entries = HashSet::with_capacity(graph.entries.len());
    for entry in &graph.entries {
        if !entries.insert(*entry) {
            errors.push(Issue::new("DuplicateEntry", Some(*entry)));
        }
        if entry.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", Some(*entry)));
            continue;
        }
    }
    if let Some(finish) = graph.finish {
        if finish.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", Some(finish)));
        }
    }
}
