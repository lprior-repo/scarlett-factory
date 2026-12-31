use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

use super::growth::project_active_with_entries;
use super::{Graph, LiveGraph, Scope};
use crate::check::{bound_configs, check};
use crate::limits::{Limits, MAX_PAYLOAD_BYTES};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image<G, N, E> {
    graph: G,
    withdrawn_nodes: N,
    withdrawn_edges: E,
}

pub(crate) fn serialize<S: Serializer>(live: &LiveGraph, serializer: S) -> Result<S::Ok, S::Error> {
    Image {
        graph: live.graph(),
        withdrawn_nodes: live.withdrawn_nodes.as_slice(),
        withdrawn_edges: live.withdrawn_edges.as_slice(),
    }
    .serialize(serializer)
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<LiveGraph, D::Error> {
    let Image {
        mut graph,
        withdrawn_nodes,
        withdrawn_edges,
    } = Image::<Graph, Vec<bool>, Vec<bool>>::deserialize(deserializer)?;
    let limits = Limits::default();
    if graph.nodes.is_empty()
        || graph.nodes.len() > limits.max_nodes
        || graph.edges.len() > limits.max_edges
        || graph.scopes.len() > limits.max_nodes
        || graph.entries.len() > graph.nodes.len()
        || withdrawn_nodes.len() != graph.nodes.len()
        || withdrawn_edges.len() != graph.edges.len()
    {
        return Err(D::Error::custom("invalid live graph lengths"));
    }
    let (graph, programs) = if withdrawn_nodes.contains(&true) || withdrawn_edges.contains(&true) {
        validate_storage(&mut graph, &withdrawn_nodes, &withdrawn_edges)
            .map_err(D::Error::custom)?;
        let projected =
            project_active_with_entries(&graph, &withdrawn_nodes, &withdrawn_edges, &graph.entries)
                .map_err(|_| D::Error::custom("invalid live graph projection"))?;
        let programs = if projected.nodes.is_empty() {
            validate_empty_scopes(&projected.scopes).map_err(D::Error::custom)?;
            Default::default()
        } else {
            check(projected)
                .map_err(|_| D::Error::custom("invalid active graph"))?
                .into_parts()
                .1
        };
        (graph, programs)
    } else {
        check(graph)
            .map_err(|_| D::Error::custom("invalid live graph"))?
            .into_parts()
    };
    Ok(LiveGraph {
        next_node: u32::try_from(graph.nodes.len()).map_err(D::Error::custom)?,
        next_edge: u32::try_from(graph.edges.len()).map_err(D::Error::custom)?,
        next_scope: u32::try_from(graph.scopes.len()).map_err(D::Error::custom)?,
        graph,
        programs,
        withdrawn_nodes,
        withdrawn_edges,
    })
}

fn validate_storage(graph: &mut Graph, nodes: &[bool], edges: &[bool]) -> Result<(), &'static str> {
    if graph
        .entries
        .iter()
        .any(|id| nodes.get(id.as_usize()) != Some(&false))
        || graph.finish.is_some_and(|id| id.as_usize() >= nodes.len())
    {
        return Err("invalid live graph entry or finish");
    }
    for (index, edge) in graph.edges.iter().enumerate() {
        if edge.id.as_usize() != index
            || edge.from.as_usize() >= nodes.len()
            || edge.to.as_usize() >= nodes.len()
        {
            return Err("invalid stored edge");
        }
    }
    let mut names = BTreeSet::new();
    let mut config = Vec::new();
    let mut remaining = edges.len();
    for (index, node) in graph.nodes.iter_mut().enumerate() {
        let retired = nodes[index];
        if retired {
            bound_configs(std::slice::from_mut(node)).map_err(|_| "invalid retired config")?;
            config.clear();
            serde_json::to_writer(&mut config, &node.config)
                .map_err(|_| "invalid retired config")?;
            if config.len() > MAX_PAYLOAD_BYTES || !node.groups.is_empty() {
                return Err("invalid retired node");
            }
        }
        if !names.insert(node.name.as_str()) || node.scope.as_usize() >= graph.scopes.len() {
            return Err("invalid stored node");
        }
        if let Some(until) = node.fanout.as_ref().and_then(|fanout| fanout.until) {
            if nodes
                .get(until.as_usize())
                .is_none_or(|target| !retired && *target)
            {
                return Err("invalid stored fanout target");
            }
        }
        for group in &node.groups {
            if group.tiers.is_empty() {
                return Err("empty stored group");
            }
            for tier in &group.tiers {
                if tier.edges.is_empty() || tier.edges.len() > remaining {
                    return Err("invalid stored tier length");
                }
                remaining -= tier.edges.len();
                for id in &tier.edges {
                    let edge = graph
                        .edges
                        .get(id.as_usize())
                        .ok_or("unknown stored edge")?;
                    if edge.from.as_usize() != index
                        || edges[id.as_usize()]
                        || nodes[edge.to.as_usize()]
                    {
                        return Err("invalid stored route");
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_empty_scopes(scopes: &[Scope]) -> Result<(), &'static str> {
    if scopes.is_empty() {
        return Err("missing root scope");
    }
    let mut names = BTreeSet::new();
    for (index, scope) in scopes.iter().enumerate() {
        if scope.name.trim().is_empty()
            || !names.insert(scope.name.as_str())
            || scope.parent.is_none() != (index == 0)
        {
            return Err("invalid stored scope");
        }
        let mut parent = scope.parent;
        let mut remaining = scopes.len();
        while let Some(id) = parent {
            remaining = remaining.checked_sub(1).ok_or("cyclic scope tree")?;
            parent = scopes
                .get(id.as_usize())
                .ok_or("unknown parent scope")?
                .parent;
        }
    }
    Ok(())
}
