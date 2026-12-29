#![forbid(unsafe_code)]

use super::model::{Edge, Graph, Node, Scope};
use crate::check::CheckedGraph;
use crate::ids::{EdgeId, NodeId};
use crate::program::Program;
use std::collections::BTreeMap;

pub struct LiveGraph {
    pub(super) graph: Graph,
    pub(super) programs: BTreeMap<String, Program>,
    pub(super) withdrawn_nodes: Vec<bool>,
    pub(super) withdrawn_edges: Vec<bool>,
    pub(super) next_node: u32,
    pub(super) next_edge: u32,
    pub(super) next_scope: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Growth {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub scopes: Vec<Scope>,
    pub withdraw_nodes: Vec<NodeId>,
    pub withdraw_edges: Vec<EdgeId>,
}

impl LiveGraph {
    #[must_use]
    pub fn new(checked: CheckedGraph) -> Self {
        let (graph, programs) = checked.into_parts();
        let next_node = graph.nodes.len().try_into().unwrap_or(u32::MAX);
        let next_edge = u32::try_from(graph.edges.len()).unwrap_or(u32::MAX);
        let next_scope = graph.scopes.len().try_into().unwrap_or(u32::MAX);
        let node_len = graph.nodes.len();
        let edge_len = graph.edges.len();
        Self {
            graph,
            programs,
            withdrawn_nodes: vec![false; node_len],
            withdrawn_edges: vec![false; edge_len],
            next_node,
            next_edge,
            next_scope,
        }
    }

    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    #[must_use]
    pub fn programs(&self) -> &BTreeMap<String, Program> {
        &self.programs
    }

    #[must_use]
    pub fn active(&self, id: NodeId) -> bool {
        id.as_usize() < self.graph.nodes.len()
            && !self
                .withdrawn_nodes
                .get(id.as_usize())
                .copied()
                .unwrap_or(false)
    }

    #[must_use]
    pub fn edge_active(&self, id: EdgeId) -> bool {
        let Some(edge) = self.graph.edges.get(id.as_usize()) else {
            return false;
        };
        edge.id == id
            && !self
                .withdrawn_edges
                .get(id.as_usize())
                .copied()
                .unwrap_or(false)
            && self.active(edge.from)
            && self.active(edge.to)
    }

    pub fn incoming(&self, id: NodeId) -> impl Iterator<Item = &Edge> {
        self.graph
            .edges
            .iter()
            .filter(move |edge| edge.to == id && self.edge_active(edge.id))
    }

    #[must_use]
    pub fn counters(&self) -> (u32, u32, u32) {
        (self.next_node, self.next_edge, self.next_scope)
    }
}
