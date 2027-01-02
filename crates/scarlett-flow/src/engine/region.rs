use super::*;
use crate::graph::{Edge, Group, Growth, Node, Tier};
use crate::limits::Limits;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

fn adjacency(
    graph: &Graph,
    live: &LiveGraph,
) -> (BTreeMap<NodeId, Vec<NodeId>>, BTreeMap<NodeId, Vec<NodeId>>) {
    let mut forward_adj: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    let mut reverse_adj: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    for edge in graph.edges.iter().filter(|edge| live.edge_active(edge.id)) {
        assert!(live.active(edge.from));
        assert!(live.active(edge.to));
        forward_adj.entry(edge.from).or_default().push(edge.to);
        reverse_adj.entry(edge.to).or_default().push(edge.from);
    }
    assert!(forward_adj.len() <= graph.nodes.len());
    assert!(reverse_adj.len() <= graph.nodes.len());
    assert_eq!(
        forward_adj.values().map(Vec::len).sum::<usize>(),
        reverse_adj.values().map(Vec::len).sum::<usize>()
    );
    (forward_adj, reverse_adj)
}

fn bfs_budget(adj: &BTreeMap<NodeId, Vec<NodeId>>) -> usize {
    let degree_total: usize = adj.values().map(Vec::len).sum();
    let budget = degree_total.saturating_add(1);
    assert!(budget >= 1);
    budget
}

fn bfs_reach(
    start: NodeId,
    stop: Option<NodeId>,
    adj: &BTreeMap<NodeId, Vec<NodeId>>,
) -> BTreeSet<NodeId> {
    let mut visited = BTreeSet::new();
    let mut pending = VecDeque::from([start]);
    let budget = bfs_budget(adj);
    let mut steps = 0_usize;
    while let Some(node) = pending.pop_front() {
        steps = steps.saturating_add(1);
        assert!(steps <= budget);
        let fresh = visited.insert(node);
        let stopped = stop == Some(node);
        assert!(visited.contains(&node));
        if fresh
            && !stopped
            && let Some(next) = adj.get(&node)
        {
            pending.extend(next.iter().copied());
        }
    }
    assert!(visited.len() <= steps);
    assert!(visited.len() <= budget);
    assert!(visited.contains(&start));
    visited
}

fn region_nodes(
    live: &LiveGraph,
    start: NodeId,
    until: Option<NodeId>,
) -> Result<Vec<NodeId>, ErrorKind> {
    let graph = live.graph();
    let node_present = graph.nodes.get(start.as_usize()).is_some();
    if !node_present {
        return Err(ErrorKind::Expansion);
    }
    assert!(live.active(start));
    let Some(exit) = until else {
        let only = vec![start];
        assert_eq!(only.len(), 1);
        assert_eq!(only.first(), Some(&start));
        return Ok(only);
    };
    let exit_valid = exit != start && live.active(exit);
    if !exit_valid {
        return Err(ErrorKind::Expansion);
    }
    let (forward_adj, reverse_adj) = adjacency(graph, live);
    let forward = bfs_reach(start, Some(exit), &forward_adj);
    if !forward.contains(&exit) {
        return Err(ErrorKind::Expansion);
    }
    let reverse = bfs_reach(exit, None, &reverse_adj);
    assert!(reverse.contains(&exit));
    if !reverse.contains(&start) {
        return Err(ErrorKind::Expansion);
    }
    let mut region = Vec::with_capacity(forward.len().min(reverse.len()));
    region.push(start);
    region.extend(
        forward
            .intersection(&reverse)
            .copied()
            .filter(|node| *node != exit && *node != start),
    );
    assert_eq!(region.first(), Some(&start));
    assert!(region.len() < forward.len());
    assert!(
        region
            .iter()
            .skip(1)
            .is_sorted_by(|left, right| left < right)
    );
    Ok(region)
}

fn fanout_until(state: &State, start: NodeId, finish: Option<NodeId>) -> Option<NodeId> {
    let live = state.live();
    let graph = live.graph();
    let root = graph.nodes.get(start.as_usize());
    let from_fanout = root
        .and_then(|node| node.fanout.as_ref())
        .and_then(|fan| fan.until);
    if from_fanout.is_some() {
        assert!(graph.nodes.get(start.as_usize()).is_some());
        return from_fanout;
    }
    let slot = state.slots.get(start.as_usize());
    let unadded = slot.is_some_and(|entry| entry.added_by.is_none());
    if unadded {
        assert!(slot.is_some());
    }
    if unadded {
        assert!(graph.nodes.get(start.as_usize()).is_some());
        finish
    } else {
        None
    }
}

fn remap_tiers(group: &Group, edge_map: &BTreeMap<EdgeId, EdgeId>) -> Result<Vec<Tier>, ErrorKind> {
    let tiers: Vec<Tier> = group
        .tiers
        .iter()
        .map(|tier| {
            let edges: Vec<EdgeId> = tier
                .edges
                .iter()
                .map(|edge| edge_map.get(edge).copied().ok_or(ErrorKind::Expansion))
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(edges.len(), tier.edges.len());
            assert!(
                tier.edges
                    .iter()
                    .zip(&edges)
                    .all(|(source, mapped)| edge_map.get(source) == Some(mapped))
            );
            Ok(Tier {
                rule: tier.rule,
                edges,
            })
        })
        .collect::<Result<Vec<_>, ErrorKind>>()?;
    assert_eq!(tiers.len(), group.tiers.len());
    Ok(tiers)
}

fn remap_groups(
    source: &Node,
    edge_map: &BTreeMap<EdgeId, EdgeId>,
) -> Result<Vec<Group>, ErrorKind> {
    let groups: Vec<Group> = source
        .groups
        .iter()
        .map(|group| {
            remap_tiers(group, edge_map).map(|tiers| Group {
                tiers,
                fallthrough_error: group.fallthrough_error,
            })
        })
        .collect::<Result<Vec<_>, ErrorKind>>()?;
    assert_eq!(groups.len(), source.groups.len());
    Ok(groups)
}

#[derive(Default)]
pub(super) struct Piece {
    pub growth: Growth,
    pub templates: Vec<NodeId>,
    pub members: Vec<Vec<NodeId>>,
    pub exits: Vec<NodeId>,
}

struct CopyPlan<'a> {
    start: NodeId,
    region: &'a [NodeId],
    region_set: BTreeSet<NodeId>,
    region_edges: Vec<&'a Edge>,
    node_base: u32,
    edge_base: u32,
}

fn hard_limits() -> Limits {
    Limits {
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
    }
}

fn check_capacity(graph: &Graph, added_nodes: usize, added_edges: usize) -> Result<(), ErrorKind> {
    let limits = hard_limits();
    let total_nodes = graph
        .nodes
        .len()
        .checked_add(added_nodes)
        .ok_or(ErrorKind::Limit)?;
    let total_edges = graph
        .edges
        .len()
        .checked_add(added_edges)
        .ok_or(ErrorKind::Limit)?;
    if total_nodes > limits.max_nodes || total_edges > limits.max_edges {
        return Err(ErrorKind::Limit);
    }
    assert!(total_nodes <= limits.max_nodes);
    assert!(total_edges <= limits.max_edges);
    assert!(added_nodes <= limits.max_nodes);
    assert!(added_edges <= limits.max_edges);
    Ok(())
}

fn withdrawn_edges(active: &[&Edge], region_set: &BTreeSet<NodeId>) -> Vec<EdgeId> {
    let ids: Vec<EdgeId> = active
        .iter()
        .filter(|edge| region_set.contains(&edge.from) || region_set.contains(&edge.to))
        .map(|edge| edge.id)
        .collect();
    assert!(ids.len() <= active.len());
    assert!(
        ids.iter()
            .all(|id| active.iter().any(|edge| edge.id == *id))
    );
    ids
}

fn fed_only_by_region(active: &[&Edge], region_set: &BTreeSet<NodeId>, target: NodeId) -> bool {
    active
        .iter()
        .filter(|edge| edge.to == target)
        .all(|edge| region_set.contains(&edge.from))
}

fn empty_piece(
    active: &[&Edge],
    region: &[NodeId],
    region_set: &BTreeSet<NodeId>,
    region_edges: &[&Edge],
) -> Piece {
    let exits: BTreeSet<NodeId> = region_edges
        .iter()
        .map(|edge| edge.to)
        .filter(|to| !region_set.contains(to))
        .filter(|to| fed_only_by_region(active, region_set, *to))
        .collect();
    let growth = Growth {
        nodes: Vec::new(),
        edges: Vec::new(),
        scopes: Vec::new(),
        withdraw_nodes: region.iter().copied().collect(),
        withdraw_edges: withdrawn_edges(active, region_set),
    };
    Piece {
        growth,
        templates: Vec::new(),
        members: Vec::new(),
        exits: exits.into_iter().collect(),
    }
}

fn clone_node(source: &Node, old: NodeId, start: NodeId, name: String) -> Node {
    let keep_fanout = old != start;
    let fanout = if keep_fanout {
        source.fanout.as_ref().map(|fanout| fanout.to_owned())
    } else {
        None
    };
    let node = Node {
        name,
        scope: source.scope,
        kind: source.kind.to_owned(),
        config: Rc::clone(&source.config),
        join: source.join,
        condition: source.condition.as_ref().map(String::from),
        max_firings: source.max_firings,
        timeout_ms: source.timeout_ms,
        stall_ms: source.stall_ms,
        run_stall_ms: source.run_stall_ms,
        retry: source.retry.to_owned(),
        groups: Vec::new(),
        fanout,
        run_on_cancel: source.run_on_cancel,
        tolerates_failure: source.tolerates_failure,
        fresh_workspace: source.fresh_workspace,
        cancel_group: source.cancel_group.as_ref().map(String::from),
        splice: source.splice,
        budget_explicit: source.budget_explicit,
    };
    assert_eq!(node.scope, source.scope);
    assert_eq!(node.budget_explicit, source.budget_explicit);
    assert_eq!(node.max_firings, source.max_firings);
    assert_eq!(node.groups.len(), 0);
    if old != start && node.fanout.is_none() {
        assert!(source.fanout.is_none());
    }
    node
}

fn copy_nodes(
    graph: &Graph,
    region: &[NodeId],
    plan: &CopyPlan,
    copy: usize,
    growth: &mut Growth,
) -> Result<(Vec<NodeId>, BTreeMap<NodeId, NodeId>), ErrorKind> {
    let mut member: Vec<NodeId> = Vec::with_capacity(region.len());
    let mut map: BTreeMap<NodeId, NodeId> = BTreeMap::new();
    for old in region.iter().copied() {
        let Some(source) = graph.nodes.get(old.as_usize()) else {
            return Err(ErrorKind::Expansion);
        };
        assert!(graph.scopes.get(source.scope.as_usize()).is_some());
        let offset = u32::try_from(growth.nodes.len()).map_err(|_| ErrorKind::Limit)?;
        let new_id = NodeId::new(plan.node_base.checked_add(offset).ok_or(ErrorKind::Limit)?);
        let base = format!("{}#{}", source.name, copy);
        let name = if graph.nodes.iter().any(|node| node.name == base)
            || growth.nodes.iter().any(|node| node.name == base)
        {
            format!("{}#{}", base, new_id.get())
        } else {
            base
        };
        let node = clone_node(source, old, plan.start, name);
        assert!(graph.nodes.get(new_id.as_usize()).is_none());
        map.insert(old, new_id);
        member.push(new_id);
        assert_eq!(map.get(&old), Some(&new_id));
        assert_eq!(member.len(), map.len());
        assert!(member.iter().all(|id| *id != old));
        growth.nodes.push(node);
    }
    assert_eq!(member.len(), region.len());
    assert_eq!(map.len(), region.len());
    Ok((member, map))
}

fn clone_edge(edge: &Edge, id: EdgeId, from: NodeId, to: NodeId) -> Edge {
    let next = Edge {
        id,
        from,
        to,
        when: edge.when.as_ref().map(String::from),
        map: edge.map.as_ref().map(String::from),
        back: edge.back,
        restart: edge.restart,
        weight: edge.weight,
        rank: edge.rank.as_ref().map(String::from),
    };
    assert_eq!(next.id, id);
    assert_eq!(next.from, from);
    assert_eq!(next.to, to);
    next
}

fn copy_edges(
    graph: &Graph,
    plan: &CopyPlan,
    map: &BTreeMap<NodeId, NodeId>,
    growth: &mut Growth,
) -> Result<BTreeMap<EdgeId, EdgeId>, ErrorKind> {
    let mut edge_maps: BTreeMap<EdgeId, EdgeId> = BTreeMap::new();
    for edge in plan.region_edges.iter().copied() {
        let from_in_region = plan.region_set.contains(&edge.from);
        let to_covered = !plan.region_set.contains(&edge.to) || map.contains_key(&edge.to);
        assert!(from_in_region);
        assert!(to_covered);
        assert!(map.contains_key(&edge.from));
        assert!(graph.nodes.get(edge.from.as_usize()).is_some());
        assert!(graph.nodes.get(edge.to.as_usize()).is_some());
        let from = match map.get(&edge.from) {
            Some(mapped) => *mapped,
            None => edge.from,
        };
        let to = match map.get(&edge.to) {
            Some(mapped) => *mapped,
            None => edge.to,
        };
        let offset = u32::try_from(growth.edges.len()).map_err(|_| ErrorKind::Limit)?;
        let id = EdgeId::new(plan.edge_base.checked_add(offset).ok_or(ErrorKind::Limit)?);
        let next = clone_edge(edge, id, from, to);
        if graph.nodes.get(next.from.as_usize()).is_none() {
            assert!(map.values().any(|mapped| *mapped == next.from));
        }
        if graph.nodes.get(next.to.as_usize()).is_none() {
            assert!(map.values().any(|mapped| *mapped == next.to));
        }
        edge_maps.insert(edge.id, id);
        growth.edges.push(next);
    }
    assert_eq!(edge_maps.len(), plan.region_edges.len());
    assert!(
        plan.region_edges
            .iter()
            .all(|edge| edge_maps.contains_key(&edge.id))
    );
    Ok(edge_maps)
}

fn remap_fanout(node: &mut Node, map: &BTreeMap<NodeId, NodeId>) {
    let mut remapped = false;
    if let Some(fan) = node.fanout.as_mut()
        && let Some(exit) = fan.until
        && let Some(mapped) = map.get(&exit).copied()
    {
        fan.until = Some(mapped);
        remapped = true;
    }
    if remapped {
        assert!(node.fanout.is_some());
    }
}

fn attach_groups(
    graph: &Graph,
    plan: &CopyPlan,
    map: &BTreeMap<NodeId, NodeId>,
    edge_maps: &BTreeMap<EdgeId, EdgeId>,
    growth: &mut Growth,
) -> Result<(), ErrorKind> {
    for old in plan.region.iter().copied() {
        let Some(&new_id) = map.get(&old) else {
            return Err(ErrorKind::Expansion);
        };
        let Some(source) = graph.nodes.get(old.as_usize()) else {
            return Err(ErrorKind::Expansion);
        };
        let groups = remap_groups(source, edge_maps)?;
        let node_base = usize::try_from(plan.node_base).map_err(|_| ErrorKind::Expansion)?;
        let Some(offset) = new_id.as_usize().checked_sub(node_base) else {
            return Err(ErrorKind::Expansion);
        };
        let Some(node) = growth.nodes.get_mut(offset) else {
            return Err(ErrorKind::Expansion);
        };
        assert!(
            node.fanout
                .as_ref()
                .and_then(|fan| fan.until)
                .is_none_or(|exit| graph.nodes.get(exit.as_usize()).is_some())
        );
        remap_fanout(node, map);
        node.groups = groups;
        let fanout_preserved =
            source
                .fanout
                .as_ref()
                .and_then(|fan| fan.until)
                .is_none_or(|exit| {
                    let mapped = match map.get(&exit) {
                        Some(value) => *value,
                        None => exit,
                    };
                    node.fanout.as_ref().and_then(|fan| fan.until) == Some(mapped)
                });
        if old != plan.start {
            assert!(fanout_preserved);
        }
        assert!(graph.nodes.get(new_id.as_usize()).is_none());
    }
    Ok(())
}

fn expand(
    graph: &Graph,
    plan: &CopyPlan,
    count: usize,
    growth: &mut Growth,
) -> Result<Vec<Vec<NodeId>>, ErrorKind> {
    let region_len = plan.region.len();
    assert!(region_len >= 1);
    let mut members: Vec<Vec<NodeId>> = Vec::with_capacity(count);
    let mut maps: Vec<BTreeMap<NodeId, NodeId>> = Vec::with_capacity(count);
    for copy in 0..count {
        let (member, map) = copy_nodes(graph, plan.region, plan, copy, growth)?;
        assert_eq!(member.len(), region_len);
        assert_eq!(map.len(), region_len);
        members.push(member);
        maps.push(map);
    }
    assert_eq!(members.len(), count);
    assert_eq!(maps.len(), count);
    assert!(members.iter().all(|member| member.len() == region_len));
    assert!(maps.iter().all(|map| map.len() == region_len));
    assert_eq!(
        growth.nodes.len(),
        region_len.checked_mul(count).ok_or(ErrorKind::Limit)?
    );
    for map in maps.iter() {
        let edge_maps = copy_edges(graph, plan, map, growth)?;
        attach_groups(graph, plan, map, &edge_maps, growth)?;
    }
    assert_eq!(members.len(), count);
    assert!(maps.iter().all(|map| map.len() == region_len));
    Ok(members)
}

pub(super) fn piece(state: &State, start: NodeId, count: usize) -> Result<Piece, ErrorKind> {
    let limits = hard_limits();
    assert!(limits.max_nodes >= 1);
    assert!(limits.max_edges >= 1);
    if count > limits.max_nodes {
        return Err(ErrorKind::Limit);
    }
    let live = state.live();
    let graph = live.graph();
    let root_present = graph.nodes.get(start.as_usize()).is_some();
    if !root_present {
        return Err(ErrorKind::Expansion);
    }
    assert!(live.active(start));
    let until = fanout_until(state, start, graph.finish);
    let region = region_nodes(live, start, until)?;
    assert!(region.contains(&start));
    let region_set: BTreeSet<NodeId> = region.iter().copied().collect();
    assert_eq!(region_set.len(), region.len());
    let added_nodes = region.len().checked_mul(count).ok_or(ErrorKind::Limit)?;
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
    assert!(
        region_edges
            .iter()
            .all(|edge| graph.nodes.get(edge.from.as_usize()).is_some())
    );
    let added_edges = region_edges
        .len()
        .checked_mul(count)
        .ok_or(ErrorKind::Limit)?;
    check_capacity(graph, added_nodes, added_edges)?;
    let input = PieceInput {
        start,
        region,
        region_set,
        active_edges,
        region_edges,
    };
    expand_piece(graph, count, added_nodes, added_edges, input)
}

struct PieceInput<'a> {
    start: NodeId,
    region: Vec<NodeId>,
    region_set: BTreeSet<NodeId>,
    active_edges: Vec<&'a Edge>,
    region_edges: Vec<&'a Edge>,
}

fn expand_piece(
    graph: &Graph,
    count: usize,
    added_nodes: usize,
    added_edges: usize,
    input: PieceInput<'_>,
) -> Result<Piece, ErrorKind> {
    let PieceInput {
        start,
        region,
        region_set,
        active_edges,
        region_edges,
    } = input;
    if count == 0 {
        return Ok(empty_piece(
            &active_edges,
            &region,
            &region_set,
            &region_edges,
        ));
    }
    let node_base = u32::try_from(graph.nodes.len()).map_err(|_| ErrorKind::Limit)?;
    let edge_base = u32::try_from(graph.edges.len()).map_err(|_| ErrorKind::Limit)?;
    let withdrawn = withdrawn_edges(&active_edges, &region_set);
    assert!(withdrawn.len() <= active_edges.len());
    let plan = CopyPlan {
        start,
        region_set,
        region_edges,
        node_base,
        edge_base,
        region: &region,
    };
    let mut growth = Growth {
        nodes: Vec::new(),
        edges: Vec::new(),
        scopes: Vec::new(),
        withdraw_nodes: Vec::new(),
        withdraw_edges: Vec::new(),
    };
    growth.withdraw_nodes.extend(region.iter().copied());
    growth.withdraw_edges.extend(withdrawn);
    let members = expand(graph, &plan, count, &mut growth)?;
    assert_eq!(members.len(), count);
    assert_eq!(growth.nodes.len(), added_nodes);
    assert_eq!(growth.edges.len(), added_edges);
    Ok(Piece {
        growth,
        templates: region,
        members,
        exits: Vec::new(),
    })
}
