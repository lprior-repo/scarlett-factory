use crate::graph::Graph;

pub(super) fn require_fresh(graph: &Graph, fresh: &[bool]) -> Result<(), usize> {
    if fresh.len() != graph.nodes.len() {
        return Err(0);
    }
    if graph.scopes.len() == 1 {
        return Ok(());
    }
    let node_count = graph.nodes.len();
    let mut incoming = vec![Vec::new(); node_count];
    for edge in &graph.edges {
        if let Some(list) = incoming.get_mut(edge.to.as_usize()) {
            list.push(edge.from.as_usize());
        }
    }
    let mut state = SearchState::new(node_count);
    for target in 0..node_count {
        if mask_flag(fresh, target) {
            continue;
        }
        if let Some(violator) = walk_scope(graph, &mut state, &incoming, target) {
            return Err(violator);
        }
    }
    Ok(())
}

struct SearchState {
    seen: Vec<usize>,
    stack: Vec<usize>,
}

impl SearchState {
    fn new(node_count: usize) -> Self {
        Self {
            seen: vec![usize::MAX; node_count],
            stack: Vec::new(),
        }
    }

    fn is_unseen(&self, node: usize, target: usize) -> bool {
        self.seen.get(node).is_some_and(|marker| *marker != target)
    }

    fn mark(&mut self, node: usize, target: usize) {
        if let Some(slot) = self.seen.get_mut(node) {
            *slot = target;
        }
    }

    fn visit(&mut self, previous: usize, current: usize, target: usize, same_scope: bool) -> bool {
        if same_scope {
            return current != target;
        }
        if self.is_unseen(previous, target) {
            self.mark(previous, target);
            self.stack.push(previous);
        }
        false
    }
}

fn walk_scope(
    graph: &Graph,
    state: &mut SearchState,
    incoming: &[Vec<usize>],
    target: usize,
) -> Option<usize> {
    let target_node = graph.nodes.get(target)?;
    state.mark(target, target);
    state.stack.push(target);
    let node_count = graph.nodes.len();
    let mut popped = 0usize;
    while let Some(current) = state.stack.pop() {
        popped += 1;
        if popped > node_count + 1 {
            return Some(current);
        }
        for &previous in incoming_for(incoming, current) {
            let Some(previous_node) = graph.nodes.get(previous) else {
                continue;
            };
            let same_scope = previous_node.scope == target_node.scope;
            if state.visit(previous, current, target, same_scope) {
                return Some(target);
            }
        }
    }
    None
}

fn incoming_for(incoming: &[Vec<usize>], index: usize) -> &[usize] {
    incoming.get(index).map(Vec::as_slice).unwrap_or(&[])
}

fn mask_flag(mask: &[bool], index: usize) -> bool {
    mask.get(index).copied().unwrap_or_default()
}
