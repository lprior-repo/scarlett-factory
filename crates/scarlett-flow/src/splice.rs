use crate::check::check;
use crate::graph::{Graph, Group, Growth, LiveGraph, Permission, Tier};
use crate::ids::{EdgeId, NodeId, ScopeId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Splice {
    pub mode: Permission,
    pub pieces: Vec<Graph>,
}

#[derive(Clone, Copy)]
struct Offsets {
    nodes: u32,
    edges: u32,
    scopes: u32,
}

struct Ledger {
    nodes: u32,
    edges: u32,
    scopes: u32,
    growth: Growth,
    entries: Vec<NodeId>,
}

pub(crate) fn plan(
    live: &LiveGraph,
    producer: NodeId,
    cancelled: bool,
    request: Splice,
) -> Result<(Growth, Vec<NodeId>), ()> {
    let live_nodes = &live.graph().nodes;
    let producer_index = producer.as_usize();
    let parent = live_nodes.get(producer_index).ok_or(())?;
    assert!(
        producer_index < live_nodes.len(),
        "producer escaped live nodes"
    );
    assert!(
        !live_nodes.is_empty(),
        "producer lookup over an empty graph"
    );
    if !live.active(producer) {
        return Err(());
    }
    if request.mode == Permission::Deny {
        return Err(());
    }
    if request.mode > parent.splice {
        return Err(());
    }
    if request.mode == Permission::Append && request.pieces.is_empty() {
        return Err(());
    }
    assert!(
        request.mode != Permission::Deny,
        "denied splice survived the gates"
    );
    assert!(
        request.mode <= parent.splice,
        "splice mode above the parent grant"
    );
    let (base_nodes, base_edges, base_scopes) = live.counters();
    let mut ledger = Ledger {
        nodes: base_nodes,
        edges: base_edges,
        scopes: base_scopes,
        growth: Growth::default(),
        entries: Vec::new(),
    };
    let piece_total = request.pieces.len();
    for piece in request.pieces {
        append_piece(&mut ledger, piece, cancelled, parent.splice, parent.scope)?;
    }
    assert!(ledger.nodes >= base_nodes, "node counter regressed");
    assert!(
        ledger.growth.nodes.len() >= piece_total,
        "growth lost a piece"
    );
    Ok((ledger.growth, ledger.entries))
}

fn append_piece(
    ledger: &mut Ledger,
    piece: Graph,
    cancelled: bool,
    parent_splice: Permission,
    parent_scope: ScopeId,
) -> Result<(), ()> {
    let prepared = prepared(piece)?;
    let next_nodes = stepped(ledger.nodes, prepared.nodes.len())?;
    let next_edges = stepped(ledger.edges, prepared.edges.len())?;
    let next_scopes = stepped(ledger.scopes, prepared.scopes.len())?;
    assert!(next_nodes > ledger.nodes, "piece added no nodes");
    assert!(next_edges >= ledger.edges, "edge offset regressed");
    let offsets = Offsets {
        nodes: ledger.nodes,
        edges: ledger.edges,
        scopes: ledger.scopes,
    };
    rebase_entries(&prepared, &offsets, ledger)?;
    rebase_scopes(prepared.scopes, parent_scope, &offsets, &mut ledger.growth)?;
    rebase_nodes(
        prepared.nodes,
        cancelled,
        parent_splice,
        &offsets,
        &mut ledger.growth,
    )?;
    rebase_piece_edges(prepared.edges, &offsets, &mut ledger.growth)?;
    ledger.nodes = next_nodes;
    ledger.edges = next_edges;
    ledger.scopes = next_scopes;
    Ok(())
}

fn prepared(piece: Graph) -> Result<Graph, ()> {
    if piece.finish.is_some() {
        return Err(());
    }
    if piece.nodes.is_empty() {
        return Err(());
    }
    let edge_total = piece.edges.len();
    let mut edge_index = 0usize;
    while edge_index < edge_total {
        assert!(edge_index < edge_total, "restart scan escaped bounds");
        let edge = piece.edges.get(edge_index).ok_or(())?;
        if edge.restart {
            return Err(());
        }
        edge_index = edge_index.checked_add(1).ok_or(())?;
    }
    assert_eq!(edge_index, edge_total, "restart scan ended early");
    let checked = check(piece).map_err(|_| ())?.into_graph();
    assert!(!checked.nodes.is_empty(), "checked piece lost its nodes");
    Ok(checked)
}

fn stepped(offset: u32, added: usize) -> Result<u32, ()> {
    let count = u32::try_from(added).map_err(|_| ())?;
    let summed = offset.checked_add(count).ok_or(())?;
    assert!(summed >= offset, "offset arithmetic regressed");
    assert_eq!(
        summed.checked_sub(offset),
        Some(count),
        "offset arithmetic lost pieces"
    );
    Ok(summed)
}

fn rebased_node(offset: u32, id: NodeId) -> Result<NodeId, ()> {
    let summed = offset.checked_add(id.get()).ok_or(())?;
    let rebuilt = NodeId::new(summed);
    assert_eq!(rebuilt.get(), summed, "rebased node id lost its value");
    assert!(
        rebuilt.get() >= offset,
        "rebased node id fell below the offset floor"
    );
    Ok(rebuilt)
}

fn rebased_edge(offset: u32, id: EdgeId) -> Result<EdgeId, ()> {
    let summed = offset.checked_add(id.get()).ok_or(())?;
    let rebuilt = EdgeId::new(summed);
    assert_eq!(rebuilt.get(), summed, "rebased edge id lost its value");
    assert!(
        rebuilt.get() >= offset,
        "rebased edge id fell below the offset floor"
    );
    Ok(rebuilt)
}

fn rebased_scope(offset: u32, id: ScopeId) -> Result<ScopeId, ()> {
    let summed = offset.checked_add(id.get()).ok_or(())?;
    let rebuilt = ScopeId::new(summed);
    assert_eq!(rebuilt.get(), summed, "rebased scope id lost its value");
    assert!(
        rebuilt.get() >= offset,
        "rebased scope id fell below the offset floor"
    );
    Ok(rebuilt)
}

fn rebase_scopes(
    scopes: Vec<crate::graph::Scope>,
    parent_scope: ScopeId,
    offsets: &Offsets,
    growth: &mut Growth,
) -> Result<(), ()> {
    let base = growth.scopes.len();
    let total = scopes.len();
    for mut scope in scopes {
        scope.name = format!("splice:{}:{}", offsets.scopes, scope.name);
        if let Some(inner) = scope.parent {
            scope.parent = Some(rebased_scope(offsets.scopes, inner)?);
        } else {
            scope.parent = Some(parent_scope);
        }
        assert!(scope.parent.is_some(), "rebased scope lost its parent");
        assert!(!scope.name.is_empty(), "rebased scope lost its name");
        growth.scopes.push(scope);
    }
    assert_eq!(growth.scopes.len().checked_sub(base), Some(total));
    Ok(())
}

fn rebase_nodes(
    nodes: Vec<crate::graph::Node>,
    cancelled: bool,
    parent_splice: Permission,
    offsets: &Offsets,
    growth: &mut Growth,
) -> Result<(), ()> {
    let base = growth.nodes.len();
    let total = nodes.len();
    for mut node in nodes {
        if node.splice > parent_splice {
            return Err(());
        }
        if cancelled && !node.run_on_cancel {
            return Err(());
        }
        node.scope = rebased_scope(offsets.scopes, node.scope)?;
        if let Some(fan) = &mut node.fanout {
            match fan.until {
                Some(until) => fan.until = Some(rebased_node(offsets.nodes, until)?),
                None => {}
            }
        }
        rebase_groups(&mut node.groups, offsets)?;
        growth.nodes.push(node);
    }
    assert_eq!(growth.nodes.len().checked_sub(base), Some(total));
    Ok(())
}

fn rebase_groups(groups: &mut [Group], offsets: &Offsets) -> Result<(), ()> {
    let total = groups.len();
    let mut index = 0usize;
    while index < total {
        assert!(index < total, "group cursor escaped bounds");
        let group = groups.get_mut(index).ok_or(())?;
        rebase_tiers(&mut group.tiers, offsets)?;
        index = index.checked_add(1).ok_or(())?;
    }
    assert_eq!(index, total, "group loop ended early");
    Ok(())
}

fn rebase_tiers(tiers: &mut [Tier], offsets: &Offsets) -> Result<(), ()> {
    let total = tiers.len();
    let mut index = 0usize;
    while index < total {
        assert!(index < total, "tier cursor escaped bounds");
        let tier = tiers.get_mut(index).ok_or(())?;
        rebase_tier_edges(&mut tier.edges, offsets)?;
        index = index.checked_add(1).ok_or(())?;
    }
    assert_eq!(index, total, "tier loop ended early");
    Ok(())
}

fn rebase_tier_edges(edges: &mut [EdgeId], offsets: &Offsets) -> Result<(), ()> {
    let total = edges.len();
    let mut index = 0usize;
    while index < total {
        assert!(index < total, "tier edge cursor escaped bounds");
        let slot = edges.get_mut(index).ok_or(())?;
        *slot = rebased_edge(offsets.edges, *slot)?;
        index = index.checked_add(1).ok_or(())?;
    }
    assert_eq!(index, total, "tier edge loop ended early");
    Ok(())
}

fn rebase_piece_edges(
    edges: Vec<crate::graph::Edge>,
    offsets: &Offsets,
    growth: &mut Growth,
) -> Result<(), ()> {
    let base = growth.edges.len();
    let total = edges.len();
    for mut edge in edges {
        edge.id = rebased_edge(offsets.edges, edge.id)?;
        edge.from = rebased_node(offsets.nodes, edge.from)?;
        edge.to = rebased_node(offsets.nodes, edge.to)?;
        growth.edges.push(edge);
    }
    assert_eq!(growth.edges.len().checked_sub(base), Some(total));
    Ok(())
}

fn rebase_entries(piece: &Graph, offsets: &Offsets, ledger: &mut Ledger) -> Result<(), ()> {
    let total = piece.entries.len();
    let mut index = 0usize;
    while index < total {
        assert!(index < total, "entry cursor escaped bounds");
        let entry = piece.entries.get(index).copied().ok_or(())?;
        ledger.entries.push(rebased_node(offsets.nodes, entry)?);
        index = index.checked_add(1).ok_or(())?;
    }
    assert_eq!(index, total, "entry loop ended early");
    Ok(())
}
