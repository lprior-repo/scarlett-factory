use std::collections::HashSet;

use crate::graph::Graph;
use crate::ids::{NodeId, ScopeId};

use super::Issue;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, warnings: &mut Vec<Issue>) {
    let mut names = HashSet::with_capacity(graph.scopes.len());
    for (index, scope) in graph.scopes.iter().enumerate() {
        let id = ScopeId::new(index as u32);
        if scope.name.trim().is_empty() || !names.insert(scope.name.as_str()) {
            errors.push(Issue::new("InvalidScope", None));
        }
        match (index, scope.parent) {
            (0, None) => {}
            (0, Some(_)) => errors.push(Issue::new("InvalidScope", None)),
            (_, None) => errors.push(Issue::new("InvalidScope", None)),
            (_, Some(parent)) if parent.as_usize() >= graph.scopes.len() => {
                errors.push(Issue::new("InvalidScope", None));
            }
            (_, Some(parent)) if parent == id => errors.push(Issue::new("InvalidScope", None)),
            _ => {}
        }
    }

    let mut state = vec![0u8; graph.scopes.len()];
    for start in 0..graph.scopes.len() {
        if state[start] != 0 {
            continue;
        }
        let mut path = Vec::new();
        let mut current = start;
        loop {
            if current >= graph.scopes.len() {
                break;
            }
            match state[current] {
                0 => {
                    state[current] = 1;
                    path.push(current);
                    current = match graph.scopes[current].parent {
                        Some(parent) => parent.as_usize(),
                        None => break,
                    };
                }
                1 => {
                    errors.push(Issue::new("InvalidScope", None));
                    break;
                }
                _ => break,
            }
        }
        for index in path {
            state[index] = 2;
        }
    }

    if graph.scopes.is_empty() {
        errors.push(Issue::new("InvalidScope", None));
        return;
    }
    let mut warned = vec![false; graph.nodes.len()];
    for (index, node) in graph.nodes.iter().enumerate() {
        if node.scope.as_usize() >= graph.scopes.len() {
            errors.push(Issue::new("UnknownScope", Some(NodeId::new(index as u32))));
        }
    }

    let mut outgoing = vec![Vec::<usize>::new(); graph.nodes.len()];
    for edge in &graph.edges {
        let from = edge.from.as_usize();
        let to = edge.to.as_usize();
        if from < graph.nodes.len() && to < graph.nodes.len() {
            outgoing[from].push(to);
        }
    }
    for (index, node) in graph.nodes.iter().enumerate() {
        let source_scope = node.scope.as_usize();
        if source_scope >= graph.scopes.len() {
            continue;
        }
        let source_id = NodeId::new(index as u32);
        for &next in &outgoing[index] {
            if graph.nodes[next].scope == node.scope {
                continue;
            }
            let mut seen = vec![false; graph.nodes.len()];
            let mut stack = vec![next];
            while let Some(current) = stack.pop() {
                if current >= graph.nodes.len() || seen[current] {
                    continue;
                }
                seen[current] = true;
                if graph.nodes[current].scope.as_usize() == source_scope {
                    if !warned[index] {
                        warnings.push(Issue::new("ScopeReentry", Some(source_id)));
                        warned[index] = true;
                    }
                    break;
                }
                stack.extend(outgoing[current].iter().copied());
            }
        }
    }
}
