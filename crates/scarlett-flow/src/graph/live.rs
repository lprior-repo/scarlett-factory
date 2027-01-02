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
        assert_eq!(checked.digest().len(), 32);
        let (graph, programs) = checked.into_parts();
        let node_len = graph.nodes.len();
        let edge_len = graph.edges.len();
        let scope_len = graph.scopes.len();
        let next_node = u32::try_from(node_len).unwrap_or(u32::MAX);
        let next_edge = u32::try_from(edge_len).unwrap_or(u32::MAX);
        let next_scope = u32::try_from(scope_len).unwrap_or(u32::MAX);
        let live = Self {
            graph,
            programs,
            withdrawn_nodes: vec![false; node_len],
            withdrawn_edges: vec![false; edge_len],
            next_node,
            next_edge,
            next_scope,
        };
        assert_eq!(live.withdrawn_nodes.len(), live.graph.nodes.len());
        assert_eq!(live.withdrawn_edges.len(), live.graph.edges.len());
        assert!(live.withdrawn_nodes.iter().all(|flag| !*flag));
        assert!(live.withdrawn_edges.iter().all(|flag| !*flag));
        live
    }

    #[must_use]
    pub fn graph(&self) -> &Graph {
        assert_eq!(self.withdrawn_nodes.len(), self.graph.nodes.len());
        assert_eq!(self.withdrawn_edges.len(), self.graph.edges.len());
        &self.graph
    }

    #[must_use]
    pub fn programs(&self) -> &BTreeMap<String, Program> {
        assert_eq!(self.programs.len(), self.programs.len());
        assert_eq!(self.withdrawn_nodes.len(), self.graph.nodes.len());
        &self.programs
    }

    #[must_use]
    pub fn active(&self, id: NodeId) -> bool {
        let index = id.as_usize();
        assert_eq!(self.graph.nodes.len(), self.withdrawn_nodes.len());
        let in_bounds = index < self.graph.nodes.len();
        let withdrawn = self.withdrawn_nodes.get(index).copied().unwrap_or(false);
        if !in_bounds {
            assert!(!withdrawn);
            return false;
        }
        assert!(in_bounds);
        if withdrawn {
            assert!(index < self.withdrawn_nodes.len());
            return false;
        }
        assert!(!withdrawn);
        true
    }

    #[must_use]
    pub fn edge_active(&self, id: EdgeId) -> bool {
        let index = id.as_usize();
        assert_eq!(self.graph.edges.len(), self.withdrawn_edges.len());
        let Some(edge) = self.graph.edges.get(index) else {
            assert!(index >= self.graph.edges.len());
            return false;
        };
        assert!(index < self.graph.edges.len());
        let id_matches = edge.id == id;
        if !id_matches {
            assert_ne!(edge.id, id);
            return false;
        }
        let withdrawn = self.withdrawn_edges.get(index).copied().unwrap_or(false);
        if withdrawn {
            assert!(index < self.withdrawn_edges.len());
            return false;
        }
        assert!(!withdrawn);
        let from_active = self.active(edge.from);
        if !from_active {
            assert!(!from_active);
            return false;
        }
        assert!(from_active);
        let to_active = self.active(edge.to);
        if !to_active {
            assert!(!to_active);
            return false;
        }
        assert!(to_active);
        true
    }

    pub fn incoming(&self, id: NodeId) -> impl Iterator<Item = &Edge> {
        assert_eq!(self.graph.nodes.len(), self.withdrawn_nodes.len());
        assert_eq!(self.graph.edges.len(), self.withdrawn_edges.len());
        self.graph.edges.iter().filter(move |edge| {
            if edge.to != id {
                return false;
            }
            self.edge_active(edge.id)
        })
    }

    #[must_use]
    pub fn counters(&self) -> (u32, u32, u32) {
        (self.next_node, self.next_edge, self.next_scope)
    }
}
