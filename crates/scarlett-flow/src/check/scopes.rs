use std::collections::{BTreeMap, BTreeSet};

use crate::graph::Graph;
use crate::ids::{NodeId, ScopeId};

use super::Issue;

fn checked_usize_from_u32(value: u32) -> usize {
    assert!(value < u32::MAX);
    usize::try_from(value).unwrap_or(0)
}

fn checked_u32_from_usize(value: usize) -> u32 {
    assert!(value < u32::MAX as usize);
    u32::try_from(value).unwrap_or(0)
}

fn checked_next_index(index: usize) -> usize {
    assert!(index < usize::MAX);
    index + 1
}

fn node_id_from_index(index: usize) -> NodeId {
    NodeId::new(checked_u32_from_usize(index))
}

fn push_invalid_scope(errors: &mut Vec<Issue>) {
    errors.push(Issue::new("InvalidScope", None));
}

fn push_unknown_scope(errors: &mut Vec<Issue>, node_index: usize) {
    errors.push(Issue::new(
        "UnknownScope",
        Some(node_id_from_index(node_index)),
    ));
}

fn push_scope_reentry(
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
    target_index: usize,
    fresh_workspace: bool,
) {
    let node = Some(node_id_from_index(target_index));
    if fresh_workspace {
        warnings.push(Issue::new("ScopeReentry", node));
    } else {
        errors.push(Issue::new("ScopeReentry", node));
    }
}

fn scope_name_is_unique(names: &mut BTreeSet<String>, name: &str) -> bool {
    names.insert(name.to_owned())
}

fn parent_is_valid(graph: &Graph, index: usize, parent: Option<ScopeId>) -> bool {
    assert!(index < graph.scopes.len());
    match parent {
        Some(parent_id) => {
            let parent_index = checked_usize_from_u32(parent_id.get());
            parent_index < graph.scopes.len() && parent_index != index
        }
        None => index == 0,
    }
}

fn inspect_scope_names(graph: &Graph, errors: &mut Vec<Issue>) {
    let mut names = BTreeSet::new();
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

fn mark_scope_path_done(state: &mut [u8], path: &[usize]) {
    for &path_index in path {
        assert!(path_index < state.len());
        state[path_index] = 2;
    }
}

fn scope_parent_index(graph: &Graph, index: usize) -> Option<usize> {
    assert!(index < graph.scopes.len());
    let parent_id = graph.scopes[index].parent?;
    let next_index = checked_usize_from_u32(parent_id.get());
    (next_index < graph.scopes.len()).then_some(next_index)
}

fn scan_scope_path(graph: &Graph, state: &mut [u8], start_index: usize) -> (bool, Vec<usize>) {
    let mut path = Vec::new();
    let mut current_index = start_index;
    let mut found_cycle = false;
    while current_index < graph.scopes.len() {
        match state[current_index] {
            0 => {
                state[current_index] = 1;
                path.push(current_index);
                let Some(next_index) = scope_parent_index(graph, current_index) else {
                    break;
                };
                match state[next_index] {
                    1 => {
                        found_cycle = true;
                        break;
                    }
                    0 => current_index = next_index,
                    2 => break,
                    _ => unreachable!("invalid scope state"),
                }
            }
            1 => {
                found_cycle = true;
                break;
            }
            2 => break,
            _ => unreachable!("invalid scope state"),
        }
    }
    (found_cycle, path)
}

fn inspect_scope_cycles(graph: &Graph, errors: &mut Vec<Issue>) {
    let mut state = vec![0u8; graph.scopes.len()];
    for start_index in 0..graph.scopes.len() {
        if state[start_index] != 0 {
            continue;
        }
        let (found_cycle, path) = scan_scope_path(graph, &mut state, start_index);
        if found_cycle {
            push_invalid_scope(errors);
        }
        mark_scope_path_done(&mut state, &path);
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
    assert!(target_index < graph.nodes.len());
    let target_scope = graph.nodes[target_index].scope;
    let mut seen = vec![false; graph.nodes.len()];
    let mut stack = vec![target_index];
    let mut steps = 0usize;
    while steps < graph.nodes.len() && !stack.is_empty() {
        steps = checked_next_index(steps);
        let Some(current_index) = stack.pop() else {
            break;
        };
        assert!(current_index < graph.nodes.len());
        let Some(previous_set) = incoming.get(&current_index) else {
            continue;
        };
        for &previous_index in previous_set {
            assert!(previous_index < graph.nodes.len());
            let previous_node = &graph.nodes[previous_index];
            if previous_node.scope == target_scope {
                if current_index != target_index {
                    return true;
                }
                continue;
            }
            if seen[previous_index] {
                continue;
            }
            seen[previous_index] = true;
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
