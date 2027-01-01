use std::collections::{BTreeMap, BTreeSet};

use petgraph::algo::has_path_connecting;
use petgraph::graph::{DiGraph, NodeIndex};

use super::Issue;
use crate::graph::Graph;
use crate::ids::NodeId;

struct RegionData {
    reached: BTreeSet<usize>,
    interior: BTreeSet<usize>,
    local: BTreeMap<usize, NodeIndex>,
    graph: DiGraph<(), ()>,
    start: NodeId,
    until: NodeId,
}

pub(super) fn inspect(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
    authored: bool,
) {
    for (position, node) in graph.nodes.iter().enumerate() {
        inspect_node(graph, position, node, authored, errors, warnings);
    }
}

fn inspect_node(
    graph: &Graph,
    position: usize,
    node: &crate::graph::Node,
    authored: bool,
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
) {
    let Some(fanout) = node.fanout.as_ref() else {
        return;
    };
    let Ok(raw_start) = u32::try_from(position) else {
        errors.push(Issue::new("InvalidRegion", None));
        return;
    };
    let start = NodeId::new(raw_start);
    if node.run_on_cancel {
        warnings.push(Issue::new("FanoutCleanup", Some(start)));
    }
    let Some(until) = effective_until(graph, position, fanout.until, authored) else {
        return;
    };
    if until == start {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    }
    if until.as_usize() >= graph.nodes.len() {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    }
    inspect_region(graph, position, start, until, errors);
}

fn effective_until(
    graph: &Graph,
    position: usize,
    declared: Option<NodeId>,
    authored: bool,
) -> Option<NodeId> {
    if declared.is_some() || !authored {
        return declared;
    }
    let finish = graph.finish?;
    let nested = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(other, node)| *other != position && node.fanout.is_some())
        .filter_map(|(other, node)| {
            let until = match node.fanout.as_ref().and_then(|fan| fan.until) {
                Some(declared_end) => declared_end,
                None => finish,
            };
            let Ok(raw_start) = u32::try_from(other) else {
                return None;
            };
            reachable(graph, NodeId::new(raw_start), until)
        })
        .any(|reached| reached.contains(&position));
    if nested { None } else { Some(finish) }
}

fn inspect_region(
    graph: &Graph,
    position: usize,
    start: NodeId,
    until: NodeId,
    errors: &mut Vec<Issue>,
) {
    let Some(reached) = reachable(graph, start, until) else {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    };
    if !reached.contains(&until.as_usize()) {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    }
    let Some(data) = build_region(graph, reached, start, until) else {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    };
    let Some(local_start) = data.local.get(&start.as_usize()).copied() else {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    };
    let Some(local_until) = data.local.get(&until.as_usize()).copied() else {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    };
    let connected = has_path_connecting(&data.graph, local_start, local_until, None);
    let Some(visited) = reverse_reachability(&data.graph, local_until) else {
        errors.push(Issue::new("InvalidRegion", Some(start)));
        return;
    };
    let valid = connected
        && all_reach_exit(&data, &visited)
        && inner_regions_valid(graph, position, &data)
        && edges_valid(graph, &data);
    if !valid {
        errors.push(Issue::new("InvalidRegion", Some(start)));
    }
}

fn reachable(graph: &Graph, start: NodeId, until: NodeId) -> Option<BTreeSet<usize>> {
    let mut reached = BTreeSet::new();
    let mut pending = vec![start.as_usize()];
    let Some(limit) = graph.edges.len().checked_add(2) else {
        return None;
    };
    let mut terminated = false;
    for _ in 0..limit {
        let Some(id) = pending.pop() else {
            terminated = true;
            break;
        };
        if !reached.insert(id) {
            continue;
        }
        if id == until.as_usize() {
            continue;
        }
        for edge in graph
            .edges
            .iter()
            .filter(|candidate| candidate.from.as_usize() == id)
        {
            let destination = edge.to.as_usize();
            if destination < graph.nodes.len() {
                pending.push(destination);
            }
        }
    }
    if !terminated {
        return None;
    }
    Some(reached)
}

fn build_region(
    graph: &Graph,
    reached: BTreeSet<usize>,
    start: NodeId,
    until: NodeId,
) -> Option<RegionData> {
    let interior: BTreeSet<usize> = reached
        .iter()
        .copied()
        .filter(|candidate| {
            if *candidate == start.as_usize() {
                return false;
            }
            if *candidate == until.as_usize() {
                return false;
            }
            true
        })
        .collect();
    let mut local = BTreeMap::new();
    let mut region = DiGraph::<(), ()>::new();
    for &id in reached.iter() {
        let index = region.add_node(());
        local.insert(id, index);
    }
    for edge in graph.edges.iter() {
        let from = edge.from.as_usize();
        let to = edge.to.as_usize();
        let from_local = local.get(&from).copied();
        let to_local = local.get(&to).copied();
        if let (Some(from_index), Some(to_index)) = (from_local, to_local) {
            region.add_edge(from_index, to_index, ());
        }
    }
    Some(RegionData {
        reached,
        interior,
        local,
        graph: region,
        start,
        until,
    })
}

fn reverse_reachability(
    region: &DiGraph<(), ()>,
    local_until: NodeIndex,
) -> Option<BTreeSet<usize>> {
    let Some(limit) = region
        .node_count()
        .checked_add(region.edge_count())
        .and_then(|total| total.checked_add(2))
    else {
        return None;
    };
    let mut visited = BTreeSet::new();
    let mut pending = vec![local_until];
    let mut terminated = false;
    for _ in 0..limit {
        let Some(index) = pending.pop() else {
            terminated = true;
            break;
        };
        let key = index.index();
        if visited.contains(&key) {
            continue;
        }
        visited.insert(key);
        pending.extend(region.neighbors_directed(index, petgraph::Direction::Incoming));
    }
    if !terminated {
        return None;
    }
    Some(visited)
}

fn all_reach_exit(data: &RegionData, visited: &BTreeSet<usize>) -> bool {
    data.reached.iter().all(|id| {
        data.local
            .get(id)
            .is_some_and(|index| visited.contains(&index.index()))
    })
}

fn inner_regions_valid(graph: &Graph, position: usize, data: &RegionData) -> bool {
    for (inner_position, inner_node) in graph.nodes.iter().enumerate() {
        if inner_position == position {
            continue;
        }
        if !data.interior.contains(&inner_position) {
            continue;
        }
        let Some(inner_until) = inner_node.fanout.as_ref().and_then(|fanout| fanout.until) else {
            continue;
        };
        if inner_until.as_usize() == inner_position {
            return false;
        }
        if inner_until == data.start {
            return false;
        }
        if inner_until != data.until && !data.reached.contains(&inner_until.as_usize()) {
            return false;
        }
    }
    true
}

fn edges_valid(graph: &Graph, data: &RegionData) -> bool {
    for edge in graph.edges.iter() {
        let from = edge.from.as_usize();
        let to = edge.to.as_usize();
        if !data.reached.contains(&from) {
            if data.interior.contains(&to) {
                return false;
            }
            continue;
        }
        if from == data.until.as_usize() {
            if data.interior.contains(&to) {
                return false;
            }
            continue;
        }
        if !data.reached.contains(&to) {
            return false;
        }
    }
    true
}
