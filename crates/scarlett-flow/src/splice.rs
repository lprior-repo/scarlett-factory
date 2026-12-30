use crate::check::check;
use crate::graph::{Graph, Growth, LiveGraph, Permission};
use crate::ids::{EdgeId, NodeId, ScopeId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Splice {
    pub mode: Permission,
    pub pieces: Vec<Graph>,
}

pub(crate) fn plan(
    live: &LiveGraph,
    producer: NodeId,
    cancelled: bool,
    request: Splice,
) -> Result<(Growth, Vec<NodeId>), ()> {
    let parent = live.graph().nodes.get(producer.as_usize()).ok_or(())?;
    if !live.active(producer)
        || request.mode == Permission::Deny
        || request.mode > parent.splice
        || (request.mode == Permission::Append && request.pieces.is_empty())
    {
        return Err(());
    }
    let (mut nodes, mut edges, mut scopes) = live.counters();
    let mut growth = Growth::default();
    let mut entries = Vec::new();
    for piece in request.pieces {
        if piece.finish.is_some() || piece.nodes.is_empty() || piece.edges.iter().any(|edge| edge.restart) {
            return Err(());
        }
        let piece = check(piece).map_err(|_| ())?.into_graph();
        let node_id = |id: NodeId| nodes.checked_add(id.get()).map(NodeId::new).ok_or(());
        let edge_id = |id: EdgeId| edges.checked_add(id.get()).map(EdgeId::new).ok_or(());
        let scope_id = |id: ScopeId| scopes.checked_add(id.get()).map(ScopeId::new).ok_or(());
        let next_nodes = nodes
            .checked_add(u32::try_from(piece.nodes.len()).map_err(|_| ())?)
            .ok_or(())?;
        let next_edges = edges
            .checked_add(u32::try_from(piece.edges.len()).map_err(|_| ())?)
            .ok_or(())?;
        let next_scopes = scopes
            .checked_add(u32::try_from(piece.scopes.len()).map_err(|_| ())?)
            .ok_or(())?;
        for mut scope in piece.scopes {
            scope.name = format!("splice:{scopes}:{}", scope.name);
            scope.parent = Some(
                scope
                    .parent
                    .map(scope_id)
                    .transpose()?
                    .unwrap_or(parent.scope),
            );
            growth.scopes.push(scope);
        }
        for mut node in piece.nodes {
            if node.splice > parent.splice || (cancelled && !node.run_on_cancel) {
                return Err(());
            }
            node.scope = scope_id(node.scope)?;
            if let Some(fan) = &mut node.fanout {
                fan.until = fan.until.map(node_id).transpose()?;
            }
            for group in &mut node.groups {
                for tier in &mut group.tiers {
                    for id in &mut tier.edges {
                        *id = edge_id(*id)?;
                    }
                }
            }
            growth.nodes.push(node);
        }
        for mut edge in piece.edges {
            edge.id = edge_id(edge.id)?;
            edge.from = node_id(edge.from)?;
            edge.to = node_id(edge.to)?;
            growth.edges.push(edge);
        }
        for entry in piece.entries {
            entries.push(node_id(entry)?);
        }
        (nodes, edges, scopes) = (next_nodes, next_edges, next_scopes);
    }
    Ok((growth, entries))
}
