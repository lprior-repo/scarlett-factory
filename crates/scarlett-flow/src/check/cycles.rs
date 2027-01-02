#![forbid(unsafe_code)]

use std::collections::VecDeque;

use petgraph::algo::kosaraju_scc;
use petgraph::graph::{Graph as DirectedGraph, NodeIndex};
use petgraph::visit::EdgeRef;

use super::Issue;
use super::topology;
use crate::graph::{Graph, Join};
use crate::ids::{EdgeId, NodeId};

fn node_id(index: usize) -> Option<NodeId> {
    match u32::try_from(index) {
        Ok(value) => Some(NodeId::new(value)),
        Err(_) => None,
    }
}

fn cell(buffer: &[usize], index: usize) -> usize {
    match buffer.get(index) {
        Some(value) => *value,
        None => usize::MAX,
    }
}

fn flag(buffer: &[bool], index: usize) -> bool {
    buffer.get(index).is_none_or(|value| *value)
}

fn mark(buffer: &mut [bool], index: usize) {
    if let Some(cell_ref) = buffer.get_mut(index) {
        *cell_ref = true;
    }
}

fn fill_components(components: &[Vec<NodeIndex>], component_of: &mut [usize]) {
    for (component, nodes) in components.iter().enumerate() {
        for node in nodes.iter() {
            if let Some(cell_ref) = component_of.get_mut(node.index()) {
                *cell_ref = component;
            }
        }
    }
}

fn check_components(components: &[Vec<NodeIndex>], component_of: &[usize]) {
    for (component, nodes) in components.iter().enumerate() {
        for node in nodes.iter() {
            assert_eq!(cell(component_of, node.index()), component);
        }
    }
}

fn unmarked_ordinary(ordinary: &DirectedGraph<(), EdgeId>, errors: &mut Vec<Issue>) {
    let components = kosaraju_scc(ordinary);
    for component in components.iter() {
        if !is_cyclic(ordinary, component) {
            continue;
        }
        let first = component
            .first()
            .copied()
            .and_then(|index| node_id(index.index()));
        errors.push(Issue::new("UnmarkedCycle", first));
    }
}

fn is_cyclic(nodes_graph: &DirectedGraph<(), EdgeId>, nodes: &[NodeIndex]) -> bool {
    nodes.len() > 1
        || nodes
            .first()
            .is_some_and(|node| nodes_graph.edges(*node).any(|edge| edge.target() == *node))
}

fn spread(
    network: &DirectedGraph<(), EdgeId>,
    component_of: &[usize],
    component: usize,
    visited: &mut [bool],
    queue: &mut VecDeque<NodeIndex>,
) {
    while let Some(node) = queue.pop_front() {
        for edge in network.edges(node) {
            let target = edge.target();
            let target_index = target.index();
            if cell(component_of, target_index) != component && !flag(visited, target_index) {
                mark(visited, target_index);
                queue.push_back(target);
            }
        }
    }
}

struct Analyzer<'a> {
    graph: &'a Graph,
    network: &'a DirectedGraph<(), EdgeId>,
    components: &'a [Vec<NodeIndex>],
    component_of: &'a [usize],
    require_explicit_budget: bool,
    errors: &'a mut Vec<Issue>,
    warnings: &'a mut Vec<Issue>,
    warned: Vec<bool>,
}

impl Analyzer<'_> {
    fn run(mut self) {
        self.budget_issues();
        self.loop_join_issues();
        self.mixed_join_warnings();
    }

    fn budget_issues(&mut self) {
        for (component, nodes) in self.components.iter().enumerate() {
            if !is_cyclic(self.network, nodes) {
                continue;
            }
            let marked = self.graph.edges.iter().any(|edge| {
                let from = cell(self.component_of, edge.from.as_usize());
                let to = cell(self.component_of, edge.to.as_usize());
                edge.back && from == component && to == component
            });
            if !marked {
                let first = nodes
                    .first()
                    .copied()
                    .and_then(|index| node_id(index.index()));
                self.errors.push(Issue::new("UnmarkedCycle", first));
                continue;
            }
            for node_index in nodes.iter() {
                self.check_budget(node_index);
            }
        }
    }

    fn check_budget(&mut self, node_index: &NodeIndex) {
        let index = node_index.index();
        if let Some(node) = self.graph.nodes.get(index) {
            let id = node_id(index);
            let explicit_required =
                self.require_explicit_budget && !node.budget_explicit && node.max_firings == 1;
            if node.max_firings == 0 || explicit_required {
                self.errors.push(Issue::new("LoopBudget", id));
            }
        }
    }

    fn loop_join_issues(&mut self) {
        for edge in self.graph.edges.iter().filter(|edge| edge.back) {
            let target = edge.to.as_usize();
            let join_ok = self
                .graph
                .nodes
                .get(target)
                .is_some_and(|node| node.join == Join::Any);
            if !join_ok {
                self.errors.push(Issue::new("LoopJoin", Some(edge.to)));
            }
        }
    }

    fn mixed_join_warnings(&mut self) {
        for (component, nodes) in self.components.iter().enumerate() {
            if !is_cyclic(self.network, nodes) {
                continue;
            }
            self.warn_outside_all_joins(component, nodes);
            self.warn_component(component, self.component_of);
        }
    }

    fn warn_outside_all_joins(&mut self, component: usize, nodes: &[NodeIndex]) {
        for node_index in nodes {
            let index = node_index.index();
            let joins_all = self
                .graph
                .nodes
                .get(index)
                .is_some_and(|node| node.join == Join::All);
            let outside_input = self
                .network
                .edges_directed(*node_index, petgraph::Direction::Incoming)
                .any(|edge| cell(self.component_of, edge.source().index()) != component);
            if joins_all && outside_input {
                self.warnings
                    .push(Issue::new("LoopOutsideJoin", node_id(index)));
            }
        }
    }

    fn warn_component(&mut self, component: usize, component_of: &[usize]) {
        let mut from_loop = vec![false; self.graph.nodes.len()];
        let mut from_outside = vec![false; self.graph.nodes.len()];
        let mut queue = VecDeque::new();
        self.seed_loop_edges(component, component_of, &mut from_loop, &mut queue);
        spread(
            self.network,
            component_of,
            component,
            &mut from_loop,
            &mut queue,
        );
        self.seed_outside_entries(component, component_of, &mut from_outside, &mut queue);
        self.seed_outside_edges(component, component_of, &mut from_outside, &mut queue);
        spread(
            self.network,
            component_of,
            component,
            &mut from_outside,
            &mut queue,
        );
        self.detect_mixed(component, component_of, &from_loop, &from_outside);
    }

    fn seed_loop_edges(
        &self,
        component: usize,
        component_of: &[usize],
        from_loop: &mut [bool],
        queue: &mut VecDeque<NodeIndex>,
    ) {
        for edge in self.network.edge_references() {
            let source = edge.source().index();
            let target = edge.target().index();
            let source_component = cell(component_of, source);
            let target_component = cell(component_of, target);
            if source_component == component
                && target_component != component
                && !flag(from_loop, target)
            {
                mark(from_loop, target);
                queue.push_back(edge.target());
            }
        }
    }

    fn seed_outside_entries(
        &self,
        component: usize,
        component_of: &[usize],
        from_outside: &mut [bool],
        queue: &mut VecDeque<NodeIndex>,
    ) {
        for entry in self.graph.entries.iter() {
            let index = entry.as_usize();
            if index >= component_of.len() {
                continue;
            }
            let outside = cell(component_of, index) != component;
            if outside && !flag(from_outside, index) {
                mark(from_outside, index);
                queue.push_back(NodeIndex::new(index));
            }
        }
    }

    fn seed_outside_edges(
        &self,
        component: usize,
        component_of: &[usize],
        from_outside: &mut [bool],
        queue: &mut VecDeque<NodeIndex>,
    ) {
        for edge in self.graph.edges.iter() {
            let target = edge.to.as_usize();
            if target >= component_of.len() {
                continue;
            }
            let outside = cell(component_of, target) != component;
            if edge.restart && outside && !flag(from_outside, target) {
                mark(from_outside, target);
                queue.push_back(NodeIndex::new(target));
            }
        }
    }

    fn detect_mixed(
        &mut self,
        component: usize,
        component_of: &[usize],
        from_loop: &[bool],
        from_outside: &[bool],
    ) {
        for index in 0..self.graph.nodes.len() {
            let already_warned = flag(&self.warned, index);
            let in_component = cell(component_of, index) == component;
            if already_warned || in_component || !flag(from_loop, index) {
                continue;
            }
            let mixed =
                self.has_mixed_input(index, component, component_of, from_loop, from_outside);
            if mixed {
                mark(&mut self.warned, index);
                let id = node_id(index);
                self.warnings.push(Issue::new("MixedLoopJoin", id));
            }
        }
    }

    fn has_mixed_input(
        &self,
        index: usize,
        component: usize,
        component_of: &[usize],
        from_loop: &[bool],
        from_outside: &[bool],
    ) -> bool {
        assert!(index < self.graph.nodes.len());
        assert!(from_loop.len() > index);
        assert!(from_outside.len() > index);
        let mut has_loop_input = false;
        let mut has_external_input = false;
        let node = NodeIndex::new(index);
        for edge in self
            .network
            .edges_directed(node, petgraph::Direction::Incoming)
        {
            let source = edge.source().index();
            let source_component = cell(component_of, source);
            let loop_edge = source_component == component || flag(from_loop, source);
            let external_edge = source_component != component && flag(from_outside, source);
            let loop_then_external = loop_edge && has_external_input;
            let external_then_loop = external_edge && has_loop_input;
            if loop_then_external || external_then_loop {
                return true;
            }
            has_loop_input |= loop_edge;
            has_external_input |= external_edge;
        }
        false
    }
}

fn fanout_in_cycles(
    graph: &Graph,
    network: &DirectedGraph<(), EdgeId>,
    components: &[Vec<NodeIndex>],
    errors: &mut Vec<Issue>,
) {
    for nodes in components.iter().filter(|nodes| is_cyclic(network, nodes)) {
        for index in nodes.iter().map(|node| node.index()) {
            let fans_out = graph
                .nodes
                .get(index)
                .is_some_and(|node| node.fanout.is_some());
            if fans_out {
                errors.push(Issue::new("FanoutInLoop", node_id(index)));
            }
        }
    }
}

pub(super) fn inspect(
    graph: &Graph,
    errors: &mut Vec<Issue>,
    warnings: &mut Vec<Issue>,
    require_explicit_budget: bool,
) {
    let ordinary = topology::network(graph, false);
    let network = topology::network(graph, true);

    unmarked_ordinary(&ordinary, errors);

    let components = kosaraju_scc(&network);
    let mut component_of = vec![usize::MAX; graph.nodes.len()];
    fill_components(&components, &mut component_of);
    check_components(&components, &component_of);
    if require_explicit_budget {
        fanout_in_cycles(graph, &network, &components, errors);
    }

    let analyzer = Analyzer {
        graph,
        network: &network,
        components: &components,
        component_of: &component_of,
        require_explicit_budget,
        errors,
        warnings,
        warned: vec![false; graph.nodes.len()],
    };
    analyzer.run();
}
