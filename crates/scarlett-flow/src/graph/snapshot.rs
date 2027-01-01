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
    assert_eq!(live.withdrawn_nodes.len(), live.graph().nodes.len());
    assert_eq!(live.withdrawn_edges.len(), live.graph().edges.len());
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
    assert!(!graph.nodes.is_empty());
    assert!(graph.nodes.len() <= limits.max_nodes);
    assert!(graph.edges.len() <= limits.max_edges);
    assert!(graph.scopes.len() <= limits.max_nodes);
    assert!(graph.entries.len() <= graph.nodes.len());
    assert_eq!(withdrawn_nodes.len(), graph.nodes.len());
    assert_eq!(withdrawn_edges.len(), graph.edges.len());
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
    let next_node = u32::try_from(graph.nodes.len()).map_err(D::Error::custom)?;
    let next_edge = u32::try_from(graph.edges.len()).map_err(D::Error::custom)?;
    let next_scope = u32::try_from(graph.scopes.len()).map_err(D::Error::custom)?;
    assert_eq!(usize::try_from(next_node), Ok(graph.nodes.len()));
    assert_eq!(usize::try_from(next_edge), Ok(graph.edges.len()));
    assert_eq!(usize::try_from(next_scope), Ok(graph.scopes.len()));
    Ok(LiveGraph {
        next_node,
        next_edge,
        next_scope,
        graph,
        programs,
        withdrawn_nodes,
        withdrawn_edges,
    })
}

fn validate_storage(graph: &mut Graph, nodes: &[bool], edges: &[bool]) -> Result<(), &'static str> {
    assert_eq!(nodes.len(), graph.nodes.len());
    assert_eq!(edges.len(), graph.edges.len());
    if graph
        .entries
        .iter()
        .any(|id| nodes.get(id.as_usize()) != Some(&false))
        || graph.finish.is_some_and(|id| id.as_usize() >= nodes.len())
    {
        return Err("invalid live graph entry or finish");
    }
    validate_edges(graph, nodes)?;
    validate_node_routes(graph, nodes, edges)
}

fn validate_edges(graph: &Graph, nodes: &[bool]) -> Result<(), &'static str> {
    assert_eq!(nodes.len(), graph.nodes.len());
    for (index, edge) in graph.edges.iter().enumerate() {
        if edge.id.as_usize() != index
            || nodes.get(edge.from.as_usize()).is_none()
            || nodes.get(edge.to.as_usize()).is_none()
        {
            return Err("invalid stored edge");
        }
    }
    assert!(
        graph
            .edges
            .iter()
            .all(|edge| nodes.get(edge.from.as_usize()).is_some()
                && nodes.get(edge.to.as_usize()).is_some())
    );
    Ok(())
}

fn validate_node_routes(
    graph: &mut Graph,
    nodes: &[bool],
    edges: &[bool],
) -> Result<(), &'static str> {
    assert_eq!(nodes.len(), graph.nodes.len());
    assert_eq!(edges.len(), graph.edges.len());
    let mut names = BTreeSet::new();
    let mut config = Vec::new();
    let mut remaining = edges.len();
    for (index, node) in graph.nodes.iter_mut().enumerate() {
        let retired = *nodes.get(index).ok_or("invalid stored node")?;
        if retired {
            bound_configs(std::slice::from_mut(node)).map_err(|_| "invalid retired config")?;
            config.clear();
            serde_json::to_writer(&mut config, &node.config)
                .map_err(|_| "invalid retired config")?;
            if config.len() > MAX_PAYLOAD_BYTES || !node.groups.is_empty() {
                return Err("invalid retired node");
            }
        }
        if !names.insert(node.name.as_str()) || graph.scopes.get(node.scope.as_usize()).is_none() {
            return Err("invalid stored node");
        }
        validate_node_fanout(node, nodes, retired)?;
        validate_node_groups(&graph.edges, node, nodes, edges, &mut remaining, index)?;
    }
    assert_eq!(names.len(), graph.nodes.len());
    assert!(remaining <= edges.len());
    Ok(())
}

fn validate_node_fanout(
    node: &super::Node,
    nodes: &[bool],
    retired: bool,
) -> Result<(), &'static str> {
    let Some(until) = node.fanout.as_ref().and_then(|fanout| fanout.until) else {
        return Ok(());
    };
    if nodes
        .get(until.as_usize())
        .is_none_or(|target| !retired && *target)
    {
        return Err("invalid stored fanout target");
    }
    Ok(())
}

fn validate_node_groups(
    records: &[super::Edge],
    node: &super::Node,
    nodes: &[bool],
    edges: &[bool],
    remaining: &mut usize,
    index: usize,
) -> Result<(), &'static str> {
    for group in &node.groups {
        if group.tiers.is_empty() {
            return Err("empty stored group");
        }
        for tier in &group.tiers {
            if tier.edges.is_empty() || tier.edges.len() > *remaining {
                return Err("invalid stored tier length");
            }
            *remaining = remaining
                .checked_sub(tier.edges.len())
                .ok_or("invalid stored tier length")?;
            for id in &tier.edges {
                validate_tier_edge(records, nodes, edges, index, id)?;
            }
        }
    }
    Ok(())
}

fn validate_tier_edge(
    records: &[super::Edge],
    nodes: &[bool],
    edges: &[bool],
    index: usize,
    id: &crate::ids::EdgeId,
) -> Result<(), &'static str> {
    let edge = records
        .get(id.as_usize())
        .ok_or("unknown stored edge")?;
    let edge_withdrawn = edges
        .get(id.as_usize())
        .copied()
        .ok_or("unknown stored edge")?;
    let target_withdrawn = nodes
        .get(edge.to.as_usize())
        .copied()
        .ok_or("unknown stored node")?;
    if edge.from.as_usize() != index || edge_withdrawn || target_withdrawn {
        return Err("invalid stored route");
    }
    Ok(())
}

fn validate_empty_scopes(scopes: &[Scope]) -> Result<(), &'static str> {
    if scopes.is_empty() {
        return Err("missing root scope");
    }
    assert!(!scopes.is_empty());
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
    assert_eq!(names.len(), scopes.len());
    Ok(())
}
