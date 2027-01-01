use crate::check::{Issue, check};
use crate::ids::{EdgeId, NodeId};
use crate::limits::Limits;

use super::{Graph, Group, Growth, LiveGraph};

impl LiveGraph {
    pub fn grow(&mut self, growth: Growth) -> Result<(), Vec<Issue>> {
        self.grow_with_entries(growth, Vec::new())
    }

    pub fn grow_with_entries(
        &mut self,
        growth: Growth,
        entries: Vec<NodeId>,
    ) -> Result<(), Vec<Issue>> {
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
        let mut errors = Vec::new();

        for id in growth.withdraw_nodes {
            let index = id.as_usize();
            if index >= staged.nodes.len() {
                errors.push(Issue::new("UnknownNode", Some(id)));
            } else if let Some(withdrawn) = withdrawn_nodes.get_mut(index) {
                *withdrawn = true;
            }
        }
        for id in growth.withdraw_edges {
            let index = id.as_usize();
            if index >= staged.edges.len() {
                errors.push(Issue::new("UnknownEdge", None));
            } else if let Some(withdrawn) = withdrawn_edges.get_mut(index) {
                *withdrawn = true;
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        let scope_base = staged.scopes.len() as u32;
        let node_base = staged.nodes.len() as u32;
        let edge_base = staged.edges.len() as u32;
        if scope_base != self.next_scope
            || node_base != self.next_node
            || edge_base != self.next_edge
        {
            return Err(vec![Issue::new("GrowthCounterMismatch", None)]);
        }

        let mut names = staged
            .nodes
            .iter()
            .map(|node| node.name.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        for node in &growth.nodes {
            if !names.insert(node.name.as_str()) {
                errors.push(Issue::new("DuplicateNode", None));
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        for (offset, edge) in growth.edges.iter().enumerate() {
            let Some(offset) = u32::try_from(offset).ok() else {
                errors.push(Issue::new("EdgeLimit", None));
                continue;
            };
            let Some(expected) = edge_base.checked_add(offset) else {
                errors.push(Issue::new("EdgeLimit", None));
                continue;
            };
            if edge.id.get() != expected {
                errors.push(Issue::new("InvalidEdge", None));
            }
            let from = edge.from.as_usize();
            let to = edge.to.as_usize();
            let total_nodes = staged.nodes.len().saturating_add(growth.nodes.len());
            if from >= total_nodes || to >= total_nodes {
                errors.push(Issue::new("UnknownNode", Some(edge.from)));
            } else if withdrawn_nodes.get(from).copied().unwrap_or(false)
                || withdrawn_nodes.get(to).copied().unwrap_or(false)
            {
                errors.push(Issue::new("InvalidEdge", Some(edge.from)));
            }
        }
        for node in &growth.nodes {
            if let Some(fanout) = &node.fanout {
                if let Some(until) = fanout.until {
                    let index = until.as_usize();
                    if index >= staged.nodes.len().saturating_add(growth.nodes.len()) {
                        errors.push(Issue::new("UnknownNode", Some(until)));
                    } else if withdrawn_nodes.get(index).copied().unwrap_or(false) {
                        errors.push(Issue::new("InvalidRegion", Some(until)));
                    }
                }
            }
            if node.scope.as_usize() >= staged.scopes.len().saturating_add(growth.scopes.len()) {
                errors.push(Issue::new("UnknownScope", None));
            }
            for group in &node.groups {
                if group.tiers.is_empty() {
                    errors.push(Issue::new("EmptyGroup", None));
                }
                for tier in &group.tiers {
                    if tier.edges.is_empty() {
                        errors.push(Issue::new("EmptyGroup", None));
                    }
                    for edge in &tier.edges {
                        if edge.as_usize() >= staged.edges.len().saturating_add(growth.edges.len())
                        {
                            errors.push(Issue::new("UnknownEdge", None));
                        } else if withdrawn_edges
                            .get(edge.as_usize())
                            .copied()
                            .unwrap_or(false)
                        {
                            errors.push(Issue::new("InvalidEdge", None));
                        } else if edge.as_usize() < staged.edges.len() {
                            let Some(existing) = staged.edges.get(edge.as_usize()) else {
                                errors.push(Issue::new("UnknownEdge", None));
                                continue;
                            };
                            if withdrawn_nodes
                                .get(existing.from.as_usize())
                                .copied()
                                .unwrap_or(false)
                                || withdrawn_nodes
                                    .get(existing.to.as_usize())
                                    .copied()
                                    .unwrap_or(false)
                            {
                                errors.push(Issue::new("InvalidEdge", None));
                            }
                        }
                    }
                }
            }
        }
        for (index, node) in staged.nodes.iter().enumerate() {
            if withdrawn_nodes.get(index).copied().unwrap_or(false) {
                continue;
            }
            if let Some(fanout) = &node.fanout {
                if let Some(until) = fanout.until {
                    let target = until.as_usize();
                    if target >= staged.nodes.len()
                        || withdrawn_nodes.get(target).copied().unwrap_or(false)
                    {
                        errors.push(Issue::new("InvalidRegion", Some(NodeId::new(index as u32))));
                    }
                }
            }
        }
        let mut requested_entries = self
            .graph
            .entries
            .iter()
            .copied()
            .filter(|id| !withdrawn_nodes.get(id.as_usize()).copied().unwrap_or(false))
            .collect::<Vec<_>>();
        for id in entries {
            let index = id.as_usize();
            if index >= staged.nodes.len().saturating_add(growth.nodes.len())
                || withdrawn_nodes.get(index).copied().unwrap_or(false)
                || requested_entries.contains(&id)
            {
                errors.push(Issue::new("InvalidEntry", Some(id)));
            } else {
                requested_entries.push(id);
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let limits = Limits::default();
        let node_total = staged.nodes.len().checked_add(growth.nodes.len());
        let edge_total = staged.edges.len().checked_add(growth.edges.len());
        let scope_total = staged.scopes.len().checked_add(growth.scopes.len());
        if node_total.is_none_or(|value| value > limits.max_nodes) {
            errors.push(Issue::new("NodeLimit", None));
        }
        if edge_total.is_none_or(|value| value > limits.max_edges) {
            errors.push(Issue::new("EdgeLimit", None));
        }
        if errors.is_empty() && scope_total.is_none_or(|value| value > limits.max_nodes) {
            errors.push(Issue::new("ScopeLimit", None));
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        staged.scopes.extend(growth.scopes);
        staged.nodes.extend(growth.nodes);
        for (offset, mut edge) in growth.edges.into_iter().enumerate() {
            let Some(offset) = u32::try_from(offset).ok() else {
                errors.push(Issue::new("EdgeLimit", None));
                break;
            };
            let id_value = edge_base.checked_add(offset);
            let Some(id_value) = id_value else {
                errors.push(Issue::new("EdgeLimit", None));
                break;
            };
            edge.id = EdgeId::new(id_value);
            staged.edges.push(edge);
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        withdrawn_nodes.resize(staged.nodes.len(), false);
        withdrawn_edges.resize(staged.edges.len(), false);

        for edge in staged.edges.iter().skip(edge_base as usize) {
            let source = edge.from.as_usize();
            if source >= staged.nodes.len() {
                errors.push(Issue::new("UnknownNode", Some(edge.from)));
                continue;
            }
            let owned = staged
                .nodes
                .get(source)
                .map(|node| {
                    node.groups
                        .iter()
                        .flat_map(|group| group.tiers.iter())
                        .flat_map(|tier| tier.edges.iter())
                        .any(|candidate| *candidate == edge.id)
                })
                .unwrap_or(false);
            if !owned {
                if let Some(node) = staged.nodes.get_mut(source) {
                    node.groups.push(Group::first(vec![edge.id]));
                }
            }
        }
        let edge_data = staged.edges.to_owned();
        for node in &mut staged.nodes {
            for group in &mut node.groups {
                for tier in &mut group.tiers {
                    tier.edges.retain(|edge| {
                        let index = edge.as_usize();
                        let Some(existing) = edge_data.get(index) else {
                            return false;
                        };
                        !withdrawn_edges.get(index).copied().unwrap_or(false)
                            && !withdrawn_nodes.get(existing.from.as_usize()).copied().unwrap_or(false)
                            && !withdrawn_nodes.get(existing.to.as_usize()).copied().unwrap_or(false)
                    });
                }
                group.tiers.retain(|tier| !tier.edges.is_empty());
            }
            node.groups.retain(|group| !group.tiers.is_empty());
        }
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
        let Some(node_delta) = staged
            .nodes
            .len()
            .checked_sub(node_base as usize)
            .and_then(|value| u32::try_from(value).ok())
        else {
            return Err(vec![Issue::new("NodeLimit", None)]);
        };
        let Some(next_node) = node_base.checked_add(node_delta)
        else {
            return Err(vec![Issue::new("NodeLimit", None)]);
        };
        let Some(edge_delta) = staged
            .edges
            .len()
            .checked_sub(edge_base as usize)
            .and_then(|value| u32::try_from(value).ok())
        else {
            return Err(vec![Issue::new("EdgeLimit", None)]);
        };
        let Some(next_edge) = edge_base.checked_add(edge_delta)
        else {
            return Err(vec![Issue::new("EdgeLimit", None)]);
        };
        let Some(scope_delta) = staged
            .scopes
            .len()
            .checked_sub(scope_base as usize)
            .and_then(|value| u32::try_from(value).ok())
        else {
            return Err(vec![Issue::new("ScopeLimit", None)]);
        };
        let Some(next_scope) = scope_base.checked_add(scope_delta)
        else {
            return Err(vec![Issue::new("ScopeLimit", None)]);
        };
        let previous = LiveGraph {
            graph: std::mem::replace(&mut self.graph, staged),
            programs: std::mem::replace(&mut self.programs, programs),
            withdrawn_nodes: std::mem::replace(&mut self.withdrawn_nodes, withdrawn_nodes),
            withdrawn_edges: std::mem::replace(&mut self.withdrawn_edges, withdrawn_edges),
            next_node: std::mem::replace(&mut self.next_node, next_node),
            next_edge: std::mem::replace(&mut self.next_edge, next_edge),
            next_scope: std::mem::replace(&mut self.next_scope, next_scope),
        };
        Ok(previous)
    }
}

pub(super) fn project_active_with_entries(
    graph: &Graph,
    withdrawn_nodes: &[bool],
    withdrawn_edges: &[bool],
    requested_entries: &[NodeId],
) -> Result<Graph, Vec<Issue>> {
    let mut node_map = vec![None; graph.nodes.len()];
    let mut nodes = Vec::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if !withdrawn_nodes.get(index).copied().unwrap_or(false) {
            if let Some(mapped) = node_map.get_mut(index) {
                *mapped = Some(NodeId::new(nodes.len() as u32));
            }
            nodes.push(node.to_owned());
        }
    }
    let mut edge_map = vec![None; graph.edges.len()];
    let mut edges = Vec::new();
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
        if let Some(mapped) = edge_map.get_mut(index) {
            *mapped = Some(EdgeId::new(edges.len() as u32));
        }
        let mut copy = edge.to_owned();
        copy.id = EdgeId::new(edges.len() as u32);
        copy.from = from;
        copy.to = to;
        edges.push(copy);
    }
    for (old, node) in graph.nodes.iter().enumerate() {
        let Some(new_id) = node_map.get(old).copied().flatten() else {
            continue;
        };
        let Some(target) = nodes.get_mut(new_id.as_usize()) else {
            return Err(vec![Issue::new("UnknownNode", Some(new_id))]);
        };
        target.scope = node.scope;
        if let Some(fanout) = &mut target.fanout {
            fanout.until = fanout
                .until
                .and_then(|id| node_map.get(id.as_usize()).copied().flatten());
        }
        target.groups = node
            .groups
            .iter()
            .filter_map(|group| {
                let mut copy = group.to_owned();
                for tier in &mut copy.tiers {
                    tier.edges.retain(|edge| {
                        edge_map
                            .get(edge.as_usize())
                            .and_then(|value| *value)
                            .is_some()
                    });
                    for edge in &mut tier.edges {
                        *edge = edge_map.get(edge.as_usize()).copied().flatten()?;
                    }
                }
                copy.tiers.retain(|tier| !tier.edges.is_empty());
                (!copy.tiers.is_empty()).then_some(copy)
            })
            .collect();
    }
    let entries = requested_entries
        .iter()
        .filter_map(|id| node_map.get(id.as_usize()).and_then(|value| *value))
        .collect();
    let finish = graph
        .finish
        .and_then(|id| node_map.get(id.as_usize()).and_then(|value| *value));
    let scopes = graph.scopes.to_owned();
    let projected = Graph {
        nodes,
        edges,
        scopes,
        entries,
        finish,
        params: Default::default(),
        env: Default::default(),
    };
    if projected.nodes.len() > Limits::default().max_nodes
        || projected.edges.len() > Limits::default().max_edges
    {
        return Err(vec![Issue::new("GraphLimit", None)]);
    }
    Ok(projected)
}
