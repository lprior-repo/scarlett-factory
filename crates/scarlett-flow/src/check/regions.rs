use std::collections::HashSet;

use petgraph::algo::has_path_connecting;
use petgraph::graph::DiGraph;

use super::Issue;
use crate::graph::Graph;
use crate::ids::NodeId;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, warnings: &mut Vec<Issue>) {
    for (position, node) in graph.nodes.iter().enumerate() {
        let Some(fanout) = node.fanout.as_ref() else {
            continue;
        };
        let start = NodeId::new(position as u32);
        if node.run_on_cancel {
            warnings.push(Issue::new("FanoutCleanup", Some(start)));
        }
        let Some(until) = fanout.until else {
            continue;
        };
        if until == start || until.as_usize() >= graph.nodes.len() {
            errors.push(Issue::new("InvalidRegion", Some(start)));
            continue;
        }

        let mut reached = HashSet::new();
        let mut pending = vec![start.as_usize()];
        while let Some(id) = pending.pop() {
            if !reached.insert(id) || id == until.as_usize() {
                continue;
            }
            for edge in graph.edges.iter().filter(|edge| edge.from.as_usize() == id) {
                if edge.to.as_usize() < graph.nodes.len() {
                    pending.push(edge.to.as_usize());
                }
            }
        }
        if !reached.contains(&until.as_usize()) {
            errors.push(Issue::new("InvalidRegion", Some(start)));
            continue;
        }

        let interior: HashSet<usize> = reached
            .iter()
            .copied()
            .filter(|id| *id != start.as_usize() && *id != until.as_usize())
            .collect();
        let mut region = DiGraph::<(), ()>::new();
        let mut local = vec![None; graph.nodes.len()];
        for &id in &reached {
            local[id] = Some(region.add_node(()));
        }
        for edge in &graph.edges {
            let from = edge.from.as_usize();
            let to = edge.to.as_usize();
            if let (Some(from), Some(to)) = (local[from], local[to]) {
                region.add_edge(from, to, ());
            }
        }
        let Some(local_start) = local[start.as_usize()] else {
            errors.push(Issue::new("InvalidRegion", Some(start)));
            continue;
        };
        let Some(local_until) = local[until.as_usize()] else {
            errors.push(Issue::new("InvalidRegion", Some(start)));
            continue;
        };
        let connected = has_path_connecting(&region, local_start, local_until, None);
        let mut reverse = vec![false; region.node_count()];
        let mut pending = vec![local_until];
        while let Some(index) = pending.pop() {
            if reverse[index.index()] {
                continue;
            }
            reverse[index.index()] = true;
            pending.extend(region.neighbors_directed(index, petgraph::Direction::Incoming));
        }
        let every_node_reaches_exit = reached.iter().all(|id| {
            local[*id]
                .map(|index| reverse[index.index()])
                .unwrap_or(false)
        });

        let mut valid = connected && every_node_reaches_exit;
        for (inner_position, inner_node) in graph.nodes.iter().enumerate() {
            if inner_position == position || !interior.contains(&inner_position) {
                continue;
            }
            let Some(inner_until) = inner_node.fanout.as_ref().and_then(|fanout| fanout.until)
            else {
                continue;
            };
            if inner_until.as_usize() == inner_position
                || inner_until == start
                || (inner_until != until && !reached.contains(&inner_until.as_usize()))
            {
                valid = false;
            }
        }
        for edge in &graph.edges {
            let from = edge.from.as_usize();
            let to = edge.to.as_usize();
            if !reached.contains(&from) {
                if interior.contains(&to) {
                    valid = false;
                }
                continue;
            }
            if from == until.as_usize() {
                if interior.contains(&to) {
                    valid = false;
                }
                continue;
            }
            if !reached.contains(&to) {
                valid = false;
            }
        }
        if !valid {
            errors.push(Issue::new("InvalidRegion", Some(start)));
        }
    }
}
