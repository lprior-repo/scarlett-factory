use super::*;
use crate::graph::{Edge, Group, Growth, Node};
use crate::limits::Limits;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

fn region_nodes(
    live: &LiveGraph,
    start: NodeId,
    until: Option<NodeId>,
) -> Result<Vec<NodeId>, ErrorKind> {
    let graph = live.graph();
    let Some(_) = graph.nodes.get(start.as_usize()) else {
        return Err(ErrorKind::Expansion);
    };
    if !live.active(start) {
        return Err(ErrorKind::Expansion);
    }
    let Some(exit) = until else {
        return Ok(vec![start]);
    };
    if exit == start || !live.active(exit) {
        return Err(ErrorKind::Expansion);
    }
    let mut forward_adj: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    let mut reverse_adj: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    for edge in graph.edges.iter().filter(|edge| live.edge_active(edge.id)) {
        forward_adj.entry(edge.from).or_default().push(edge.to);
        reverse_adj.entry(edge.to).or_default().push(edge.from);
    }
    let mut forward = BTreeSet::new();
    let mut queue = VecDeque::from([start]);
    while let Some(node) = queue.pop_front() {
        if !forward.insert(node) || node == exit {
            continue;
        }
        if let Some(next) = forward_adj.get(&node) {
            queue.extend(next.iter().copied());
        }
    }
    if !forward.contains(&exit) {
        return Err(ErrorKind::Expansion);
    }
    let mut reverse = BTreeSet::new();
    let mut queue = VecDeque::from([exit]);
    while let Some(node) = queue.pop_front() {
        if !reverse.insert(node) {
            continue;
        }
        if let Some(previous) = reverse_adj.get(&node) {
            queue.extend(previous.iter().copied());
        }
    }
    let mut region: Vec<NodeId> = forward
        .intersection(&reverse)
        .copied()
        .filter(|node| *node != exit)
        .collect();
    if !region.contains(&start) {
        return Err(ErrorKind::Expansion);
    }
    region.sort_unstable();
    region.retain(|node| *node != start);
    region.insert(0, start);
    Ok(region)
}

fn remap_groups(
    source: &Node,
    edge_map: &BTreeMap<EdgeId, EdgeId>,
) -> Result<Vec<Group>, ErrorKind> {
    source
        .groups
        .iter()
        .map(|group| {
            let tiers = group
                .tiers
                .iter()
                .map(|tier| {
                    let edges = tier
                        .edges
                        .iter()
                        .map(|edge| edge_map.get(edge).copied().ok_or(ErrorKind::Expansion))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Tier {
                        rule: tier.rule,
                        edges,
                    })
                })
                .collect::<Result<Vec<_>, ErrorKind>>()?;
            Ok(Group {
                tiers,
                fallthrough_error: group.fallthrough_error,
            })
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Piece {
    pub growth: Growth,
    pub templates: Vec<NodeId>,
    pub members: Vec<Vec<NodeId>>,
}

pub(super) fn piece(state: &State, start: NodeId, count: usize) -> Result<Piece, ErrorKind> {
    let live = state.live();
    if count > Limits::default().max_nodes {
        return Err(ErrorKind::Limit);
    }
    let graph = live.graph();
    let Some(root) = graph.nodes.get(start.as_usize()) else {
        return Err(ErrorKind::Expansion);
    };
    let until = root.fanout.as_ref().and_then(|fan| fan.until).or_else(|| {
        let slot = state.slots.get(start.as_usize())?;
        slot.added_by.is_none().then_some(graph.finish).flatten()
    });
    let region = region_nodes(live, start, until)?;
    if region.is_empty() || region.len().checked_mul(count).is_none() {
        return Err(ErrorKind::Limit);
    }
    let added_nodes = region.len().checked_mul(count).ok_or(ErrorKind::Limit)?;
    if graph
        .nodes
        .len()
        .checked_add(added_nodes)
        .is_none_or(|n| n > Limits::default().max_nodes)
    {
        return Err(ErrorKind::Limit);
    }
    let region_set: BTreeSet<NodeId> = region.iter().copied().collect();
    let active_edges: Vec<&Edge> = graph
        .edges
        .iter()
        .filter(|edge| live.edge_active(edge.id))
        .collect();
    let region_edges: Vec<&Edge> = active_edges
        .iter()
        .filter(|edge| region_set.contains(&edge.from))
        .copied()
        .collect();
    let added_per_copy = region_edges.len();
    let new_edges = added_per_copy.checked_mul(count).ok_or(ErrorKind::Limit)?;
    if graph
        .edges
        .len()
        .checked_add(new_edges)
        .is_none_or(|n| n > Limits::default().max_edges)
    {
        return Err(ErrorKind::Limit);
    }

    if count == 0 {
        return Ok(Piece::default());
    }
    let node_base = u32::try_from(graph.nodes.len()).map_err(|_| ErrorKind::Limit)?;
    let edge_base = u32::try_from(graph.edges.len()).map_err(|_| ErrorKind::Limit)?;
    let mut growth = Growth::default();
    growth.withdraw_nodes.extend(region.iter().copied());
    growth.withdraw_edges.extend(
        active_edges
            .iter()
            .filter(|edge| region_set.contains(&edge.from) || region_set.contains(&edge.to))
            .map(|edge| edge.id),
    );
    let mut members = Vec::with_capacity(count);
    let mut maps = Vec::with_capacity(count);
    for copy in 0..count {
        let mut map = BTreeMap::new();
        let mut member = Vec::with_capacity(region.len());
        for old in &region {
            let Some(source) = graph.nodes.get(old.as_usize()) else {
                return Err(ErrorKind::Expansion);
            };
            let offset = u32::try_from(growth.nodes.len()).map_err(|_| ErrorKind::Limit)?;
            let new_id = NodeId::new(node_base.checked_add(offset).ok_or(ErrorKind::Limit)?);
            let node = Node {
                name: format!("{}#{}", source.name, copy),
                scope: source.scope,
                kind: source.kind.to_owned(),
                config: Rc::clone(&source.config),
                join: source.join,
                condition: source.condition.as_ref().map(String::from),
                max_firings: source.max_firings,
                timeout_ms: source.timeout_ms,
                retry: source.retry.to_owned(),
                groups: Vec::new(),
                fanout: (*old != start)
                    .then(|| source.fanout.as_ref())
                    .flatten()
                    .map(|fanout| fanout.to_owned()),
                run_on_cancel: source.run_on_cancel,
                tolerates_failure: source.tolerates_failure,
                fresh_workspace: source.fresh_workspace,
                cancel_group: source.cancel_group.as_ref().map(String::from),
                splice: source.splice,
                budget_explicit: source.budget_explicit,
            };
            map.insert(*old, new_id);
            member.push(new_id);
            growth.nodes.push(node);
        }
        members.push(member);
        maps.push(map);
    }

    for map in maps.iter() {
        let mut edge_maps = BTreeMap::new();
        for edge in &region_edges {
            let from = map.get(&edge.from).copied().unwrap_or(edge.from);
            let to = map.get(&edge.to).copied().unwrap_or(edge.to);
            let offset = u32::try_from(growth.edges.len()).map_err(|_| ErrorKind::Limit)?;
            let id = EdgeId::new(edge_base.checked_add(offset).ok_or(ErrorKind::Limit)?);
            let mut next = Edge {
                id: edge.id,
                from: edge.from,
                to: edge.to,
                when: edge.when.as_ref().map(String::from),
                map: edge.map.as_ref().map(String::from),
                back: edge.back,
                restart: edge.restart,
                weight: edge.weight,
                rank: edge.rank.as_ref().map(String::from),
            };
            next.id = id;
            next.from = from;
            next.to = to;
            growth.edges.push(next);
            edge_maps.insert(edge.id, id);
        }
        for old in &region {
            let Some(&new_id) = map.get(old) else {
                return Err(ErrorKind::Expansion);
            };
            let Some(source) = graph.nodes.get(old.as_usize()) else {
                return Err(ErrorKind::Expansion);
            };
            let groups = remap_groups(source, &edge_maps)?;
            let Some(index) = new_id.as_usize().checked_sub(node_base as usize) else {
                return Err(ErrorKind::Expansion);
            };
            let Some(node) = growth.nodes.get_mut(index) else {
                return Err(ErrorKind::Expansion);
            };
            if let Some(fan) = node.fanout.as_mut() {
                if let Some(exit) = fan.until {
                    if let Some(mapped) = map.get(&exit).copied() {
                        fan.until = Some(mapped);
                    }
                }
            }
            node.groups = groups;
        }
    }
    Ok(Piece {
        growth,
        templates: region,
        members,
    })
}
