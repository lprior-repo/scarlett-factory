use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{Graph, Node};
use crate::ids::NodeId;
use crate::limits::Limits;

use super::Issue;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    check_limits(graph, errors);
    check_node_names(graph, errors);
    check_edges(graph, errors);
    check_scope_parents(graph, errors);
    check_nodes(graph, errors);
    check_entries(graph, errors);
    check_finish(graph, errors);
}

fn check_limits(graph: &Graph, errors: &mut Vec<Issue>) {
    let limits = Limits {
        max_nodes: crate::limits::MAX_GRAPH_NODES,
        max_edges: crate::limits::MAX_GRAPH_EDGES,
        max_workflow_bytes: crate::limits::MAX_WORKFLOW_BYTES,
        max_payload_bytes: crate::limits::MAX_PAYLOAD_BYTES,
        max_running_steps: crate::limits::MAX_RUNNING_STEPS,
        max_log_records: crate::limits::MAX_LOG_RECORDS,
        max_log_bytes: crate::limits::MAX_LOG_BYTES,
        max_snapshot_records: crate::limits::MAX_SNAPSHOT_RECORDS,
        max_snapshot_bytes: crate::limits::MAX_SNAPSHOT_BYTES,
        max_executions: crate::limits::MAX_EXECUTIONS,
        max_nested_run_depth: crate::limits::MAX_NESTED_RUN_DEPTH,
    };
    if graph.nodes.len() > limits.max_nodes {
        errors.push(Issue::new("NodeLimit", None));
    }
    if graph.edges.len() > limits.max_edges {
        errors.push(Issue::new("EdgeLimit", None));
    }
    if graph.scopes.len() > limits.max_nodes {
        errors.push(Issue::new("ScopeLimit", None));
    }
}

fn check_node_names(graph: &Graph, errors: &mut Vec<Issue>) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if seen.insert(node.name.as_str(), index).is_some() {
            errors.push(Issue::new("DuplicateNode", Some(node_id_from(index))));
        }
    }
}

fn check_edges(graph: &Graph, errors: &mut Vec<Issue>) {
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        let key = u64::from(edge.id.get());
        if !seen.insert(key) {
            errors.push(Issue::new("DuplicateEdge", None));
        } else if !matches!(u64::try_from(index), Ok(value) if value == key) {
            errors.push(Issue::new("InvalidEdge", None));
        }
        if edge.from.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", None));
        }
        if edge.to.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", None));
        }
    }
}

fn check_scope_parents(graph: &Graph, errors: &mut Vec<Issue>) {
    for scope in &graph.scopes {
        if let Some(parent) = scope.parent {
            if parent.as_usize() >= graph.scopes.len() {
                errors.push(Issue::new("UnknownScope", None));
            }
        }
    }
}

fn check_nodes(graph: &Graph, errors: &mut Vec<Issue>) {
    for (index, node) in graph.nodes.iter().enumerate() {
        let id = node_id_from(index);
        if node.scope.as_usize() >= graph.scopes.len() {
            errors.push(Issue::new("UnknownScope", Some(id)));
        }
        check_node_tier_edges(node, graph, id, errors);
        check_node_fanout(node, graph, id, errors);
    }
}

fn check_node_tier_edges(node: &Node, graph: &Graph, id: NodeId, errors: &mut Vec<Issue>) {
    for group in &node.groups {
        for tier in &group.tiers {
            for edge_id in &tier.edges {
                if edge_id.as_usize() >= graph.edges.len() {
                    errors.push(Issue::new("UnknownEdge", Some(id)));
                }
            }
        }
    }
}

fn check_node_fanout(node: &Node, graph: &Graph, id: NodeId, errors: &mut Vec<Issue>) {
    if let Some(until) = node.fanout.as_ref().and_then(|fanout| fanout.until) {
        if until.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", Some(id)));
        }
    }
}

fn check_entries(graph: &Graph, errors: &mut Vec<Issue>) {
    if graph.entries.is_empty() {
        errors.push(Issue::new("MissingEntry", None));
    }
    let mut seen: BTreeSet<NodeId> = BTreeSet::new();
    for entry in &graph.entries {
        if !seen.insert(*entry) {
            errors.push(Issue::new("DuplicateEntry", Some(*entry)));
        }
        if entry.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", Some(*entry)));
        }
    }
}

fn check_finish(graph: &Graph, errors: &mut Vec<Issue>) {
    if let Some(finish) = graph.finish {
        if finish.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("UnknownNode", Some(finish)));
        }
    }
}

fn node_id_from(index: usize) -> NodeId {
    let value = match u32::try_from(index) {
        Ok(value) => value,
        Err(_) => u32::MAX,
    };
    NodeId::new(value)
}
