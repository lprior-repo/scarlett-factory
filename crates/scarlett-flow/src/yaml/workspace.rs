use crate::graph::{Graph, NodeId};

pub(super) fn require_fresh(graph: &Graph, fresh: &[bool]) -> Result<(), NodeId> {
    if graph.scopes.len() == 1 {
        return Ok(());
    }

    let mut incoming = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        incoming[edge.to.as_usize()].push(edge.from.as_usize());
    }

    let mut seen = vec![usize::MAX; graph.nodes.len()];
    let mut stack = Vec::new();
    for (target, node) in graph.nodes.iter().enumerate() {
        if fresh[target] {
            continue;
        }
        stack.push(target);
        while let Some(current) = stack.pop() {
            for &previous in &incoming[current] {
                if graph.nodes[previous].scope == node.scope {
                    if current != target {
                        return Err(NodeId::new(target as u32));
                    }
                } else if seen[previous] != target {
                    seen[previous] = target;
                    stack.push(previous);
                }
            }
        }
    }
    Ok(())
}
