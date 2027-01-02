use std::collections::{BTreeMap, BTreeSet};

use crate::graph::Graph;
use crate::ids::{NodeId, ScopeId};

use super::Issue;

fn checked_usize_from_u32(value: u32) -> usize {
    match usize::try_from(value) {
        Ok(value) => value,
        Err(_) => 0,
    }
}

fn checked_u32_from_usize(value: usize) -> Option<u32> {
    match u32::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => None,
    }
}

fn node_id_from_index(index: usize) -> Option<NodeId> {
    checked_u32_from_usize(index).map(NodeId::new)
}

fn push_invalid_scope(errors: &mut Vec<Issue>) {
    errors.push(Issue::new("InvalidScope", None));
}

fn push_unknown_scope(errors: &mut Vec<Issue>, node_index: usize) {
    errors.push(Issue::new("UnknownScope", node_id_from_index(node_index)));
}

fn push_scope_reentry(
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
    target_index: usize,
    fresh_workspace: bool,
) {
    let node = node_id_from_index(target_index);
    if fresh_workspace {
        warnings.push(Issue::new("ScopeReentry", node));
    } else {
        errors.push(Issue::new("ScopeReentry", node));
    }
}

fn scope_name_is_unique<'a>(names: &mut BTreeSet<&'a str>, name: &'a str) -> bool {
    names.insert(name)
}

fn parent_is_valid(graph: &Graph, index: usize, parent: Option<ScopeId>) -> bool {
    match parent {
        Some(parent_id) => {
            let parent_index = checked_usize_from_u32(parent_id.get());
            parent_index < graph.scopes.len() && parent_index != index
        }
        None => index == 0,
    }
}

fn inspect_scope_names(graph: &Graph, errors: &mut Vec<Issue>) {
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for scope in &graph.scopes {
        let name_is_valid = !scope.name.trim().is_empty();
        if !name_is_valid || !scope_name_is_unique(&mut names, &scope.name) {
            push_invalid_scope(errors);
        }
    }
}

fn inspect_scope_parents(graph: &Graph, errors: &mut Vec<Issue>) {
    for (scope_index, scope) in graph.scopes.iter().enumerate() {
        if !parent_is_valid(graph, scope_index, scope.parent) {
            push_invalid_scope(errors);
        }
    }
}

fn mark_scope_path_done(done: &mut BTreeSet<usize>, path: &[usize]) {
    done.extend(path.iter().copied());
}

fn scope_parent_index(graph: &Graph, index: usize) -> Option<usize> {
    let Some(scope) = graph.scopes.get(index) else {
        return None;
    };
    let parent_id = scope.parent?;
    let next_index = checked_usize_from_u32(parent_id.get());
    (next_index < graph.scopes.len()).then_some(next_index)
}

fn scan_scope_path(
    graph: &Graph,
    in_path: &mut BTreeSet<usize>,
    done: &BTreeSet<usize>,
    start_index: usize,
) -> (bool, Vec<usize>) {
    let mut path = Vec::new();
    let mut current_index = start_index;
    let mut found_cycle = false;
    for _ in 0..=graph.scopes.len() {
        if done.contains(&current_index) {
            break;
        }
        if in_path.contains(&current_index) {
            found_cycle = true;
            break;
        }
        in_path.insert(current_index);
        path.push(current_index);
        let Some(next_index) = scope_parent_index(graph, current_index) else {
            break;
        };
        current_index = next_index;
    }
    (found_cycle, path)
}

fn inspect_scope_cycles(graph: &Graph, errors: &mut Vec<Issue>) {
    let mut done: BTreeSet<usize> = BTreeSet::new();
    for start_index in 0..graph.scopes.len() {
        if done.contains(&start_index) {
            continue;
        }
        let mut in_path: BTreeSet<usize> = BTreeSet::new();
        let (found_cycle, path) = scan_scope_path(graph, &mut in_path, &done, start_index);
        if found_cycle {
            push_invalid_scope(errors);
        }
        mark_scope_path_done(&mut done, &path);
    }
}

fn inspect_node_scopes(graph: &Graph, errors: &mut Vec<Issue>) {
    if graph.scopes.is_empty() {
        push_invalid_scope(errors);
        return;
    }
    for (node_index, node) in graph.nodes.iter().enumerate() {
        let scope_index = checked_usize_from_u32(node.scope.get());
        if scope_index >= graph.scopes.len() {
            push_unknown_scope(errors, node_index);
        }
    }
}

fn build_incoming(graph: &Graph) -> BTreeMap<usize, BTreeSet<usize>> {
    let mut incoming = BTreeMap::new();
    for target_index in 0..graph.nodes.len() {
        incoming.insert(target_index, BTreeSet::new());
    }
    for edge in &graph.edges {
        let from_index = checked_usize_from_u32(edge.from.get());
        let to_index = checked_usize_from_u32(edge.to.get());
        if from_index < graph.nodes.len() && to_index < graph.nodes.len() {
            incoming.entry(to_index).or_default().insert(from_index);
        }
    }
    incoming
}

fn has_scope_reentry(
    graph: &Graph,
    incoming: &BTreeMap<usize, BTreeSet<usize>>,
    target_index: usize,
) -> bool {
    let Some(target_node) = graph.nodes.get(target_index) else {
        return false;
    };
    let target_scope = target_node.scope;
    let mut seen = vec![false; graph.nodes.len()];
    let mut stack: Vec<usize> = Vec::new();
    stack.push(target_index);
    for _ in 0..graph.nodes.len() {
        let Some(current_index) = stack.pop() else {
            break;
        };
        let Some(previous_set) = incoming.get(&current_index) else {
            continue;
        };
        for &previous_index in previous_set {
            let Some(previous_node) = graph.nodes.get(previous_index) else {
                continue;
            };
            if previous_node.scope == target_scope {
                if current_index != target_index {
                    return true;
                }
                continue;
            }
            let Some(flag) = seen.get_mut(previous_index) else {
                continue;
            };
            if *flag {
                continue;
            }
            *flag = true;
            stack.push(previous_index);
        }
    }
    false
}

fn inspect_scope_reentry(graph: &Graph, errors: &mut Vec<Issue>, warnings: &mut Vec<Issue>) {
    let incoming = build_incoming(graph);
    for (target_index, node) in graph.nodes.iter().enumerate() {
        if has_scope_reentry(graph, &incoming, target_index) {
            push_scope_reentry(errors, warnings, target_index, node.fresh_workspace);
        }
    }
}

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, warnings: &mut Vec<Issue>) {
    inspect_scope_names(graph, errors);
    inspect_scope_parents(graph, errors);
    inspect_scope_cycles(graph, errors);
    inspect_node_scopes(graph, errors);
    inspect_scope_reentry(graph, errors, warnings);
}
