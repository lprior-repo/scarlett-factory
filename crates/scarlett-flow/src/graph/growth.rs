use crate::check::{Issue, check};
use crate::ids::{EdgeId, NodeId};
use crate::limits::Limits;

use super::{Graph, Group, Growth, LiveGraph};

impl LiveGraph {
    pub fn grow(&mut self, growth: Growth) -> Result<(), Vec<Issue>> {
        assert_eq!(self.withdrawn_nodes.len(), self.graph.nodes.len());
        assert_eq!(self.withdrawn_edges.len(), self.graph.edges.len());
        self.grow_with_entries(growth, Vec::new())
    }

    pub fn grow_with_entries(
        &mut self,
        growth: Growth,
        entries: Vec<NodeId>,
    ) -> Result<(), Vec<Issue>> {
        assert_eq!(self.withdrawn_nodes.len(), self.graph.nodes.len());
        assert_eq!(self.withdrawn_edges.len(), self.graph.edges.len());
        self.grow_reversible(growth, entries).map(|_| ())
    }

    pub(crate) fn grow_reversible(
        &mut self,
        mut growth: Growth,
        entries: Vec<NodeId>,
    ) -> Result<LiveGraph, Vec<Issue>> {
        crate::check::bound_configs(&mut growth.nodes)?;
        let mut staged = self.graph.to_owned();
        let mut withdrawn_nodes = self.withdrawn_nodes.to_owned();
        let mut withdrawn_edges = self.withdrawn_edges.to_owned();

        withdraw_requested(&staged, &mut withdrawn_nodes, &mut withdrawn_edges, &growth)?;
        let (scope_base, node_base, edge_base) = staged_bases(&staged, self)?;
        check_duplicate_names(&staged, &growth)?;
        let mut errors = validate_new_edges(&staged, &withdrawn_nodes, &growth, edge_base);
        errors.extend(validate_new_nodes(
            &staged,
            &withdrawn_nodes,
            &withdrawn_edges,
            &growth,
        ));
        errors.extend(validate_existing_regions(&staged, &withdrawn_nodes));
        let total_nodes = staged
            .nodes
            .len()
            .checked_add(growth.nodes.len())
            .ok_or_else(|| vec![Issue::new("NodeLimit", None)])?;
        let requested_entries =
            collect_requested_entries(&self.graph, &withdrawn_nodes, &entries, total_nodes)?;
        if !errors.is_empty() {
            return Err(errors);
        }
        errors.extend(limit_issues(&staged, &growth, errors.len()));
        if !errors.is_empty() {
            return Err(errors);
        }

        staged.scopes.extend(growth.scopes);
        staged.nodes.extend(growth.nodes);
        errors.extend(apply_growth_edges(&mut staged, growth.edges, edge_base));
        if !errors.is_empty() {
            return Err(errors);
        }
        withdrawn_nodes.resize(staged.nodes.len(), false);
        withdrawn_edges.resize(staged.edges.len(), false);
        errors.extend(attach_unowned_edges(&mut staged, edge_base));
        prune_withdrawn(&mut staged, &withdrawn_nodes, &withdrawn_edges);
        if !errors.is_empty() {
            return Err(errors);
        }

        let projected = project_active_with_entries(
            &staged,
            &withdrawn_nodes,
            &withdrawn_edges,
            &requested_entries,
        )?;
        let checked = match check(projected) {
            Ok(checked) => checked,
            Err(mut issues) => {
                errors.append(&mut issues);
                return Err(errors);
            }
        };
        let (_, programs) = checked.into_parts();

        staged.entries = requested_entries;
        let next_node = advanced_counter(node_base, staged.nodes.len(), "NodeLimit")?;
        let next_edge = advanced_counter(edge_base, staged.edges.len(), "EdgeLimit")?;
        let next_scope = advanced_counter(scope_base, staged.scopes.len(), "ScopeLimit")?;
        let previous = LiveGraph {
            graph: std::mem::replace(&mut self.graph, staged),
            programs: std::mem::replace(&mut self.programs, programs),
            withdrawn_nodes: std::mem::replace(&mut self.withdrawn_nodes, withdrawn_nodes),
            withdrawn_edges: std::mem::replace(&mut self.withdrawn_edges, withdrawn_edges),
            next_node: std::mem::replace(&mut self.next_node, next_node),
            next_edge: std::mem::replace(&mut self.next_edge, next_edge),
            next_scope: std::mem::replace(&mut self.next_scope, next_scope),
        };
        assert_eq!(self.withdrawn_nodes.len(), self.graph.nodes.len());
        assert_eq!(self.withdrawn_edges.len(), self.graph.edges.len());
        Ok(previous)
    }
}

fn withdraw_requested(
    staged: &Graph,
    withdrawn_nodes: &mut [bool],
    withdrawn_edges: &mut [bool],
    growth: &Growth,
) -> Result<(), Vec<Issue>> {
    let mut errors = Vec::new();
    for id in &growth.withdraw_nodes {
        let index = id.as_usize();
        if index >= staged.nodes.len() {
            errors.push(Issue::new("UnknownNode", Some(*id)));
        } else if let Some(withdrawn) = withdrawn_nodes.get_mut(index) {
            *withdrawn = true;
        }
    }
    for id in &growth.withdraw_edges {
        let index = id.as_usize();
        if index >= staged.edges.len() {
            errors.push(Issue::new("UnknownEdge", None));
        } else if let Some(withdrawn) = withdrawn_edges.get_mut(index) {
            *withdrawn = true;
        }
    }
    assert_eq!(withdrawn_nodes.len(), staged.nodes.len());
    assert_eq!(withdrawn_edges.len(), staged.edges.len());
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn staged_bases(staged: &Graph, live: &LiveGraph) -> Result<(u32, u32, u32), Vec<Issue>> {
    let scope_base =
        u32::try_from(staged.scopes.len()).map_err(|_| vec![Issue::new("ScopeLimit", None)])?;
    let node_base =
        u32::try_from(staged.nodes.len()).map_err(|_| vec![Issue::new("NodeLimit", None)])?;
    let edge_base =
        u32::try_from(staged.edges.len()).map_err(|_| vec![Issue::new("EdgeLimit", None)])?;
    if scope_base != live.next_scope || node_base != live.next_node || edge_base != live.next_edge {
        return Err(vec![Issue::new("GrowthCounterMismatch", None)]);
    }
    assert_ne!(live.next_node, u32::MAX);
    assert_ne!(live.next_edge, u32::MAX);
    Ok((scope_base, node_base, edge_base))
}

fn check_duplicate_names(staged: &Graph, growth: &Growth) -> Result<(), Vec<Issue>> {
    let mut names = staged
        .nodes
        .iter()
        .map(|node| node.name.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names.len(), staged.nodes.len());
    for node in &growth.nodes {
        if !names.insert(node.name.as_str()) {
            return Err(vec![Issue::new("DuplicateNode", None)]);
        }
    }
    let total = staged.nodes.len().saturating_add(growth.nodes.len());
    assert!(names.len() <= total);
    Ok(())
}

fn validate_new_edges(
    staged: &Graph,
    withdrawn_nodes: &[bool],
    growth: &Growth,
    edge_base: u32,
) -> Vec<Issue> {
    let mut errors = Vec::new();
    let total_nodes = staged.nodes.len().saturating_add(growth.nodes.len());
    for (offset, edge) in growth.edges.iter().enumerate() {
        validate_edge_offset(&mut errors, edge, edge_base, offset);
        validate_edge_endpoints(&mut errors, edge, total_nodes, withdrawn_nodes);
    }
    assert_eq!(withdrawn_nodes.len(), staged.nodes.len());
    assert!(errors.len() <= growth.edges.len().saturating_mul(4));
    errors
}

fn validate_edge_offset(
    errors: &mut Vec<Issue>,
    edge: &super::Edge,
    edge_base: u32,
    offset: usize,
) {
    let Ok(offset_value) = u32::try_from(offset) else {
        errors.push(Issue::new("EdgeLimit", None));
        return;
    };
    let Some(expected) = edge_base.checked_add(offset_value) else {
        errors.push(Issue::new("EdgeLimit", None));
        return;
    };
    if edge.id.get() != expected {
        errors.push(Issue::new("InvalidEdge", None));
    }
}

fn validate_edge_endpoints(
    errors: &mut Vec<Issue>,
    edge: &super::Edge,
    total_nodes: usize,
    withdrawn_nodes: &[bool],
) {
    let from = edge.from.as_usize();
    let to = edge.to.as_usize();
    if from >= total_nodes || to >= total_nodes {
        errors.push(Issue::new("UnknownNode", Some(edge.from)));
    } else if withdrawn_nodes.get(from).copied().unwrap_or(false)
        || withdrawn_nodes.get(to).copied().unwrap_or(false)
    {
        errors.push(Issue::new("InvalidEdge", Some(edge.from)));
    }
}

fn validate_new_nodes(
    staged: &Graph,
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
    growth: &Growth,
) -> Vec<Issue> {
    let mut errors = Vec::new();
    let total_nodes = staged.nodes.len().saturating_add(growth.nodes.len());
    for node in &growth.nodes {
        validate_node_fanout(&mut errors, node, total_nodes, withdrawn_nodes);
        validate_node_scope(&mut errors, node, staged, growth);
        validate_node_groups(
            &mut errors,
            node,
            staged,
            withdrawn_nodes,
            withdrawn_edges,
            growth,
        );
    }
    assert!(total_nodes >= staged.nodes.len());
    assert!(withdrawn_nodes.len() >= staged.nodes.len());
    errors
}

fn validate_node_fanout(
    errors: &mut Vec<Issue>,
    node: &super::Node,
    total_nodes: usize,
    withdrawn_nodes: &[bool],
) {
    let Some(fanout) = &node.fanout else {
        return;
    };
    let Some(until) = fanout.until else {
        return;
    };
    let index = until.as_usize();
    if index >= total_nodes {
        errors.push(Issue::new("UnknownNode", Some(until)));
    } else if withdrawn_nodes.get(index).copied().unwrap_or(false) {
        errors.push(Issue::new("InvalidRegion", Some(until)));
    }
}

fn validate_node_scope(
    errors: &mut Vec<Issue>,
    node: &super::Node,
    staged: &Graph,
    growth: &Growth,
) {
    if node.scope.as_usize() >= staged.scopes.len().saturating_add(growth.scopes.len()) {
        errors.push(Issue::new("UnknownScope", None));
    }
}

fn validate_node_groups(
    errors: &mut Vec<Issue>,
    node: &super::Node,
    staged: &Graph,
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
    growth: &Growth,
) {
    let total_edges = staged.edges.len().saturating_add(growth.edges.len());
    for group in &node.groups {
        if group.tiers.is_empty() {
            errors.push(Issue::new("EmptyGroup", None));
        }
        for tier in &group.tiers {
            if tier.edges.is_empty() {
                errors.push(Issue::new("EmptyGroup", None));
            }
            for edge in &tier.edges {
                if let Some(issue) =
                    tier_edge_issue(staged, withdrawn_nodes, withdrawn_edges, total_edges, edge)
                {
                    errors.push(issue);
                }
            }
        }
    }
}

fn tier_edge_issue(
    staged: &Graph,
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
    total_edges: usize,
    edge: &EdgeId,
) -> Option<Issue> {
    let index = edge.as_usize();
    if index >= total_edges {
        return Some(Issue::new("UnknownEdge", None));
    }
    if withdrawn_edges.get(index).copied().unwrap_or(false) {
        return Some(Issue::new("InvalidEdge", None));
    }
    if index < staged.edges.len() {
        let existing = staged.edges.get(index)?;
        let from_gone = withdrawn_nodes
            .get(existing.from.as_usize())
            .copied()
            .unwrap_or(false);
        let to_gone = withdrawn_nodes
            .get(existing.to.as_usize())
            .copied()
            .unwrap_or(false);
        if from_gone || to_gone {
            return Some(Issue::new("InvalidEdge", None));
        }
    }
    assert!(u32::try_from(index).is_ok());
    assert!(index < total_edges);
    None
}

fn validate_existing_regions(staged: &Graph, withdrawn_nodes: &[bool]) -> Vec<Issue> {
    let mut errors = Vec::new();
    assert_eq!(withdrawn_nodes.len(), staged.nodes.len());
    for (index, node) in staged.nodes.iter().enumerate() {
        if withdrawn_nodes.get(index).copied().unwrap_or(false) {
            continue;
        }
        let Some(fanout) = &node.fanout else {
            continue;
        };
        let Some(until) = fanout.until else {
            continue;
        };
        let target = until.as_usize();
        if target >= staged.nodes.len() || withdrawn_nodes.get(target).copied().unwrap_or(false) {
            if let Ok(index_value) = u32::try_from(index) {
                errors.push(Issue::new("InvalidRegion", Some(NodeId::new(index_value))));
            }
        }
    }
    assert!(errors.len() <= staged.nodes.len());
    assert!(u32::try_from(staged.nodes.len()).is_ok() || staged.nodes.is_empty());
    errors
}

fn collect_requested_entries(
    graph: &Graph,
    withdrawn_nodes: &[bool],
    entries: &[NodeId],
    total_nodes: usize,
) -> Result<Vec<NodeId>, Vec<Issue>> {
    let mut requested_entries = graph
        .entries
        .iter()
        .copied()
        .filter(|id| !withdrawn_nodes.get(id.as_usize()).copied().unwrap_or(false))
        .collect::<Vec<_>>();
    for id in entries {
        let index = id.as_usize();
        if index >= total_nodes
            || withdrawn_nodes.get(index).copied().unwrap_or(false)
            || requested_entries.contains(id)
        {
            return Err(vec![Issue::new("InvalidEntry", Some(*id))]);
        }
        requested_entries.push(*id);
    }
    let distinct = requested_entries
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(distinct.len(), requested_entries.len());
    assert!(requested_entries.len() <= total_nodes);
    Ok(requested_entries)
}

fn limit_issues(staged: &Graph, growth: &Growth, prior_errors: usize) -> Vec<Issue> {
    let limits = Limits::default();
    let node_total = staged.nodes.len().checked_add(growth.nodes.len());
    let edge_total = staged.edges.len().checked_add(growth.edges.len());
    let scope_total = staged.scopes.len().checked_add(growth.scopes.len());
    let mut issues = Vec::new();
    if node_total.is_none_or(|value| value > limits.max_nodes) {
        issues.push(Issue::new("NodeLimit", None));
    }
    if edge_total.is_none_or(|value| value > limits.max_edges) {
        issues.push(Issue::new("EdgeLimit", None));
    }
    if prior_errors == 0
        && issues.is_empty()
        && scope_total.is_none_or(|value| value > limits.max_nodes)
    {
        issues.push(Issue::new("ScopeLimit", None));
    }
    assert!(limits.max_nodes > 0);
    assert!(limits.max_edges > 0);
    issues
}

fn apply_growth_edges(
    staged: &mut Graph,
    growth_edges: Vec<super::Edge>,
    edge_base: u32,
) -> Vec<Issue> {
    let mut errors = Vec::new();
    for (offset, mut edge) in growth_edges.into_iter().enumerate() {
        let Ok(offset_value) = u32::try_from(offset) else {
            errors.push(Issue::new("EdgeLimit", None));
            break;
        };
        let Some(id_value) = edge_base.checked_add(offset_value) else {
            errors.push(Issue::new("EdgeLimit", None));
            break;
        };
        edge.id = EdgeId::new(id_value);
        staged.edges.push(edge);
    }
    assert!(usize::try_from(edge_base).is_ok());
    assert!(u32::try_from(staged.edges.len()).is_ok());
    errors
}

fn attach_unowned_edges(staged: &mut Graph, edge_base: u32) -> Vec<Issue> {
    let mut errors = Vec::new();
    let Ok(base_usize) = usize::try_from(edge_base) else {
        return vec![Issue::new("EdgeLimit", None)];
    };
    assert!(base_usize <= staged.edges.len());
    for edge in staged.edges.iter().skip(base_usize) {
        let Some(node) = staged.nodes.get_mut(edge.from.as_usize()) else {
            errors.push(Issue::new("UnknownNode", Some(edge.from)));
            continue;
        };
        attach_edge_to_node(node, edge.id);
    }
    assert!(!staged.nodes.is_empty() || staged.edges.is_empty());
    errors
}

fn attach_edge_to_node(node: &mut super::Node, edge_id: EdgeId) {
    let owned = node
        .groups
        .iter()
        .flat_map(|group| &group.tiers)
        .any(|tier| tier.edges.contains(&edge_id));
    if !owned {
        node.groups.push(Group::first(vec![edge_id]));
    }
}

fn prune_withdrawn(staged: &mut Graph, withdrawn_nodes: &[bool], withdrawn_edges: &[bool]) {
    assert_eq!(withdrawn_nodes.len(), staged.nodes.len());
    assert_eq!(withdrawn_edges.len(), staged.edges.len());
    let edge_data = &staged.edges;
    for node in &mut staged.nodes {
        for group in &mut node.groups {
            for tier in &mut group.tiers {
                tier.edges
                    .retain(|edge| keep_edge(edge, edge_data, withdrawn_nodes, withdrawn_edges));
            }
            group.tiers.retain(|tier| !tier.edges.is_empty());
        }
        node.groups.retain(|group| !group.tiers.is_empty());
    }
    assert_eq!(withdrawn_nodes.len(), staged.nodes.len());
}

fn keep_edge(
    edge: &EdgeId,
    edge_data: &[super::Edge],
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
) -> bool {
    let index = edge.as_usize();
    let Some(existing) = edge_data.get(index) else {
        return false;
    };
    !withdrawn_edges.get(index).copied().unwrap_or(false)
        && !withdrawn_nodes
            .get(existing.from.as_usize())
            .copied()
            .unwrap_or(false)
        && !withdrawn_nodes
            .get(existing.to.as_usize())
            .copied()
            .unwrap_or(false)
}

fn advanced_counter(base: u32, new_len: usize, issue: &'static str) -> Result<u32, Vec<Issue>> {
    assert!(new_len >= usize::try_from(base).unwrap_or(usize::MAX));
    let delta = new_len
        .checked_sub(usize::try_from(base).unwrap_or(usize::MAX))
        .and_then(|value| u32::try_from(value).ok());
    let Some(delta) = delta else {
        return Err(vec![Issue::new(issue, None)]);
    };
    let next = base.checked_add(delta);
    if let Ok(expected) = u32::try_from(new_len) {
        assert_eq!(next, Some(expected));
    }
    next.ok_or_else(|| vec![Issue::new(issue, None)])
}

pub(super) fn project_active_with_entries(
    graph: &Graph,
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
    requested_entries: &[NodeId],
) -> Result<Graph, Vec<Issue>> {
    let node_projection = project_nodes(graph, withdrawn_nodes)?;
    let edge_projection = project_edges(
        graph,
        withdrawn_nodes,
        withdrawn_edges,
        &node_projection.map,
    )?;
    let mut projected_nodes = node_projection.nodes;
    for (old, node) in graph.nodes.iter().enumerate() {
        let Some(new_id) = node_projection.map.get(old).copied().flatten() else {
            continue;
        };
        let Some(target) = projected_nodes.get_mut(new_id.as_usize()) else {
            return Err(vec![Issue::new("UnknownNode", Some(new_id))]);
        };
        remap_node(target, node, &node_projection.map, &edge_projection.map)?;
    }
    let entries = requested_entries
        .iter()
        .filter_map(|id| {
            node_projection
                .map
                .get(id.as_usize())
                .and_then(|value| *value)
        })
        .collect();
    let finish = graph.finish.and_then(|id| {
        node_projection
            .map
            .get(id.as_usize())
            .and_then(|value| *value)
    });
    let scopes = graph.scopes.to_owned();
    let projected = Graph {
        nodes: projected_nodes,
        edges: edge_projection.edges,
        scopes,
        entries,
        finish,
        params: Default::default(),
        env: Default::default(),
    };
    let limits = Limits::default();
    if projected.nodes.len() > limits.max_nodes || projected.edges.len() > limits.max_edges {
        return Err(vec![Issue::new("GraphLimit", None)]);
    }
    assert!(projected.entries.len() <= projected.nodes.len());
    assert!(projected.edges.len() <= graph.edges.len());
    Ok(projected)
}

struct NodeProjection {
    map: Vec<Option<NodeId>>,
    nodes: Vec<super::Node>,
}

struct EdgeProjection {
    map: Vec<Option<EdgeId>>,
    edges: Vec<super::Edge>,
}

fn project_nodes(graph: &Graph, withdrawn_nodes: &[bool]) -> Result<NodeProjection, Vec<Issue>> {
    let mut projection = NodeProjection {
        map: vec![None; graph.nodes.len()],
        nodes: Vec::new(),
    };
    for (index, node) in graph.nodes.iter().enumerate() {
        if withdrawn_nodes.get(index).copied().unwrap_or(false) {
            continue;
        }
        let Ok(mapped_index) = u32::try_from(projection.nodes.len()) else {
            return Err(vec![Issue::new("NodeLimit", None)]);
        };
        if let Some(mapped) = projection.map.get_mut(index) {
            *mapped = Some(NodeId::new(mapped_index));
        }
        projection.nodes.push(node.to_owned());
    }
    assert_eq!(projection.map.len(), graph.nodes.len());
    assert!(projection.nodes.len() <= graph.nodes.len());
    Ok(projection)
}

fn project_edges(
    graph: &Graph,
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
    node_map: &[Option<NodeId>],
) -> Result<EdgeProjection, Vec<Issue>> {
    let mut projection = EdgeProjection {
        map: vec![None; graph.edges.len()],
        edges: Vec::new(),
    };
    for (index, edge) in graph.edges.iter().enumerate() {
        let from_index = edge.from.as_usize();
        let to_index = edge.to.as_usize();
        if from_index >= graph.nodes.len() || to_index >= graph.nodes.len() {
            return Err(vec![Issue::new("UnknownNode", Some(edge.from))]);
        }
        if withdrawn_edges.get(index).copied().unwrap_or(false)
            || withdrawn_nodes.get(from_index).copied().unwrap_or(false)
            || withdrawn_nodes.get(to_index).copied().unwrap_or(false)
        {
            continue;
        }
        let (Some(from), Some(to)) = (
            node_map.get(from_index).copied().flatten(),
            node_map.get(to_index).copied().flatten(),
        ) else {
            continue;
        };
        let Ok(mapped_index) = u32::try_from(projection.edges.len()) else {
            return Err(vec![Issue::new("EdgeLimit", None)]);
        };
        if let Some(mapped) = projection.map.get_mut(index) {
            *mapped = Some(EdgeId::new(mapped_index));
        }
        let mut copy = edge.to_owned();
        copy.id = EdgeId::new(mapped_index);
        copy.from = from;
        copy.to = to;
        projection.edges.push(copy);
    }
    assert_eq!(projection.map.len(), graph.edges.len());
    assert!(projection.edges.len() <= graph.edges.len());
    Ok(projection)
}

fn remap_node(
    target: &mut super::Node,
    original: &super::Node,
    node_map: &[Option<NodeId>],
    edge_map: &[Option<EdgeId>],
) -> Result<(), Vec<Issue>> {
    target.scope = original.scope;
    if let Some(fanout) = &mut target.fanout {
        fanout.until = fanout
            .until
            .and_then(|id| node_map.get(id.as_usize()).copied().flatten());
    }
    let mut groups = Vec::new();
    for group in &original.groups {
        let mut copy = group.to_owned();
        remap_group_tiers(&mut copy, edge_map)?;
        copy.tiers.retain(|tier| !tier.edges.is_empty());
        if !copy.tiers.is_empty() {
            groups.push(copy);
        }
    }
    target.groups = groups;
    assert!(target.groups.len() <= original.groups.len());
    assert!(edge_map.len() >= original.groups.len() || original.groups.is_empty());
    Ok(())
}

fn remap_group_tiers(
    group: &mut super::Group,
    edge_map: &[Option<EdgeId>],
) -> Result<(), Vec<Issue>> {
    for tier in &mut group.tiers {
        tier.edges.retain(|edge| {
            edge_map
                .get(edge.as_usize())
                .and_then(|value| *value)
                .is_some()
        });
        for edge in &mut tier.edges {
            let Some(mapped) = edge_map.get(edge.as_usize()).copied().flatten() else {
                return Err(vec![Issue::new("UnknownEdge", None)]);
            };
            *edge = mapped;
        }
    }
    Ok(())
}
