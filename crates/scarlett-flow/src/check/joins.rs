use std::collections::{BTreeMap, BTreeSet};

use petgraph::algo::toposort;

use crate::graph::{Graph, Group, Join};
use crate::ids::NodeId;

use super::Issue;

type Label = (u64, u64);
type Provenance = BTreeSet<Label>;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let choice = edge_choice(graph);
    let incoming = incoming_edges(graph);
    let provenance = node_provenance(graph, &incoming, &choice);

    inspect_nodes(graph, &incoming, &provenance, &choice, errors);
}

fn edge_choice(graph: &Graph) -> Vec<Option<Label>> {
    let mut choice: Vec<Option<Label>> = vec![None; graph.edges.len()];
    for (node_index, node) in graph.nodes.iter().enumerate() {
        for (local_index, group) in node.groups.iter().enumerate() {
            assign_group_choice(&mut choice, node_index, local_index, group);
        }
    }

    choice
}

fn assign_group_choice(
    choice: &mut [Option<Label>],
    node_index: usize,
    local_index: usize,
    group: &Group,
) {
    let mut arms: BTreeSet<usize> = BTreeSet::new();
    for tier in &group.tiers {
        for edge_id in &tier.edges {
            let index = edge_id.as_usize();
            if index < choice.len() {
                arms.insert(index);
            }
        }
    }
    if arms.len() < 2 {
        return;
    }

    let label = group_label(node_index, local_index);
    for (position, edge_index) in arms.into_iter().enumerate() {
        let Some(slot) = choice.get_mut(edge_index) else {
            continue;
        };
        let position = match u64::try_from(position) {
            Ok(value) => value,
            Err(_) => u64::MAX,
        };
        *slot = Some((label, position));
    }
}

fn group_label(node_index: usize, local_index: usize) -> u64 {
    let node = match u64::try_from(node_index) {
        Ok(value) => value,
        Err(_) => u64::MAX,
    };
    let local = match u64::try_from(local_index) {
        Ok(value) => value,
        Err(_) => u64::MAX,
    };
    let shifted = match node.checked_mul(1u64 << 32) {
        Some(value) => value,
        None => u64::MAX,
    };
    match shifted.checked_add(local) {
        Some(value) => value,
        None => u64::MAX,
    }
}

fn incoming_edges(graph: &Graph) -> Vec<Vec<usize>> {
    let mut incoming: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
    for (edge_index, edge) in graph.edges.iter().enumerate() {
        if edge.back || edge.restart {
            continue;
        }
        if let Some(bucket) = incoming.get_mut(edge.to.as_usize()) {
            bucket.push(edge_index);
        }
    }

    incoming
}

fn node_provenance(
    graph: &Graph,
    incoming: &[Vec<usize>],
    choice: &[Option<Label>],
) -> Vec<Provenance> {
    let mut provenance: Vec<Provenance> = vec![BTreeSet::new(); graph.nodes.len()];
    let order: Vec<petgraph::prelude::NodeIndex> =
        match toposort(&super::topology::network(graph, false), None) {
            Ok(order) => order,
            Err(_) => Vec::new(),
        };

    let entries: BTreeSet<usize> = graph.entries.iter().map(|entry| entry.as_usize()).collect();
    for item in order {
        let index = item.index();

        if index >= graph.nodes.len() || entries.contains(&index) {
            continue;
        }
        let Some(node) = graph.nodes.get(index) else {
            continue;
        };
        let Some(edges) = incoming.get(index) else {
            continue;
        };
        if edges.is_empty() {
            continue;
        }
        let candidates = edge_provenance(graph, edges, choice, &provenance);
        let next = match node.join {
            Join::All => candidates.iter().flatten().copied().collect(),
            Join::Any => any_provenance(&candidates),
            Join::Quorum(required) => quorum_provenance(&candidates, required),
        };
        if let Some(slot) = provenance.get_mut(index) {
            *slot = next;
        }
    }

    provenance
}

fn edge_provenance(
    graph: &Graph,
    edges: &[usize],
    choice: &[Option<Label>],
    provenance: &[Provenance],
) -> Vec<Provenance> {
    let mut candidates = Vec::with_capacity(edges.len());
    for edge_index in edges {
        let Some(edge) = graph.edges.get(*edge_index) else {
            continue;
        };
        let Some(source) = provenance.get(edge.from.as_usize()) else {
            continue;
        };
        let mut candidate: Provenance = source.clone();
        if let Some(Some(label)) = choice.get(edge.id.as_usize()) {
            candidate.insert(*label);
        }
        candidates.push(candidate);
    }

    candidates
}

fn quorum_provenance(candidates: &[Provenance], required: u32) -> Provenance {
    let threshold = winning_threshold(candidates.len(), required);
    let mut counts: BTreeMap<Label, usize> = BTreeMap::new();
    for candidate in candidates {
        for label in candidate {
            let count = counts.entry(*label).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
    counts
        .iter()
        .filter(|(_, count)| **count >= threshold)
        .map(|(label, _)| *label)
        .collect()
}

fn winning_threshold(candidates: usize, required: u32) -> usize {
    let required = match usize::try_from(required) {
        Ok(value) => value,
        Err(_) => usize::MAX,
    };
    match candidates
        .checked_sub(required)
        .and_then(|difference| difference.checked_add(1))
    {
        Some(value) => value,
        None => 1,
    }
}

fn any_provenance(sets: &[Provenance]) -> Provenance {
    let Some(first) = sets.first() else {
        return BTreeSet::new();
    };
    let groups: BTreeSet<u64> = first
        .iter()
        .map(|(group, _)| *group)
        .filter(|group| {
            sets.iter()
                .all(|set| set.iter().any(|(candidate, _)| candidate == group))
        })
        .collect();
    sets.iter()
        .flatten()
        .copied()
        .filter(|(group, _)| groups.contains(group))
        .collect()
}

struct NodeContext<'a> {
    graph: &'a Graph,
    provenance: &'a [Provenance],
    choice: &'a [Option<Label>],
}

fn inspect_nodes(
    graph: &Graph,
    incoming: &[Vec<usize>],
    provenance: &[Provenance],
    choice: &[Option<Label>],
    errors: &mut Vec<Issue>,
) {
    let context = NodeContext {
        graph,
        provenance,
        choice,
    };
    for (node_index, node) in graph.nodes.iter().enumerate() {
        let Some(edges) = incoming.get(node_index) else {
            continue;
        };
        inspect_node(&context, node_index, node.join, edges, errors);
    }
}

fn inspect_node(
    context: &NodeContext<'_>,
    node_index: usize,
    join: Join,
    edges: &[usize],
    errors: &mut Vec<Issue>,
) {
    let Some(node_id) = node_id(node_index) else {
        return;
    };
    let incoming_count = match u32::try_from(edges.len()) {
        Ok(value) => value,
        Err(_) => u32::MAX,
    };
    let required = match join {
        Join::All => incoming_count,
        Join::Any => return,
        Join::Quorum(value) => value,
    };
    if matches!(join, Join::Quorum(_)) && (required == 0 || required > incoming_count) {
        push_once(errors, "InvalidQuorum", Some(node_id));
        return;
    }
    if incoming_count < 2 {
        return;
    }
    let labels = edge_labels(context.graph, edges, context.provenance, context.choice);

    match join {
        Join::All => {
            if has_choice(&labels) && all_join_impossible(&labels) {
                push_once(errors, "ImpossibleJoin", Some(node_id));
            }
        }
        Join::Any => {}
        Join::Quorum(_) => quorum_check(&labels, required, node_id, errors),
    }
}

fn node_id(index: usize) -> Option<NodeId> {
    match u32::try_from(index) {
        Ok(value) => Some(NodeId::new(value)),
        Err(_) => None,
    }
}

fn edge_labels(
    graph: &Graph,
    edges: &[usize],
    provenance: &[Provenance],
    choice: &[Option<Label>],
) -> Vec<Provenance> {
    let mut labels = Vec::with_capacity(edges.len());
    for edge_index in edges {
        let Some(edge) = graph.edges.get(*edge_index) else {
            continue;
        };
        let Some(source) = provenance.get(edge.from.as_usize()) else {
            continue;
        };
        let mut label: Provenance = source.clone();
        if let Some(Some(choice)) = choice.get(edge.id.as_usize()) {
            label.insert(*choice);
        }
        labels.push(label);
    }

    labels
}

fn has_choice(labels: &[Provenance]) -> bool {
    labels.iter().any(|set| !set.is_empty())
}

fn all_join_impossible(labels: &[Provenance]) -> bool {
    let groups = collect_groups(labels);
    for group in groups {
        let (constrained, max_arm) = constrained_stats(labels, group);
        let Some(unconstrained) = labels.len().checked_sub(constrained.len()) else {
            continue;
        };

        if max_arm.saturating_add(unconstrained) < labels.len() {
            return true;
        }
    }

    false
}

fn collect_groups(labels: &[Provenance]) -> BTreeSet<u64> {
    let mut groups: BTreeSet<u64> = BTreeSet::new();
    for set in labels {
        for (group, _) in set {
            groups.insert(*group);
        }
    }

    groups
}

fn constrained_stats(labels: &[Provenance], group: u64) -> (Vec<usize>, usize) {
    let mut constrained: Vec<usize> = Vec::new();
    for (index, set) in labels.iter().enumerate() {
        if set.iter().any(|(candidate, _)| *candidate == group) {
            constrained.push(index);
        }
    }
    let mut arms: BTreeMap<u64, usize> = BTreeMap::new();
    for index in &constrained {
        let Some(set) = labels.get(*index) else {
            continue;
        };
        for (candidate, arm) in set {
            if *candidate != group {
                continue;
            }
            let count = arms.entry(*arm).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
    let max_arm = match arms.values().max() {
        Some(value) => *value,
        None => 0,
    };

    (constrained, max_arm)
}

fn quorum_check(labels: &[Provenance], required: u32, node_id: NodeId, errors: &mut Vec<Issue>) {
    let upper_start = match u32::try_from(labels.len()) {
        Ok(value) => value,
        Err(_) => u32::MAX,
    };
    if required == upper_start && has_exclusive_pair(labels) {
        push_once(errors, "ImpossibleJoin", Some(node_id));
        return;
    }
    let total_loss = greedy_loss(labels);
    let upper_bound = upper_start.saturating_sub(total_loss);

    if required > upper_bound {
        push_once(errors, "ImpossibleJoin", Some(node_id));
    }
}

fn has_exclusive_pair(labels: &[Provenance]) -> bool {
    for (left, left_set) in labels.iter().enumerate() {
        for right_set in labels.iter().skip(left.saturating_add(1)) {
            if mutually_exclusive(left_set, right_set) {
                return true;
            }
        }
    }

    false
}

fn greedy_loss(labels: &[Provenance]) -> u32 {
    let mut losses: Vec<(Vec<usize>, u32)> = Vec::new();
    for group in collect_groups(labels) {
        let (constrained, max_arm) = constrained_stats(labels, group);
        let Some(unconstrained) = labels.len().checked_sub(constrained.len()) else {
            continue;
        };
        let total = saturated_u32(labels.len());
        let free = saturated_u32(unconstrained);
        let arm = saturated_u32(max_arm);
        let loss = total.saturating_sub(free).saturating_sub(arm);

        losses.push((constrained, loss));
    }
    losses.sort_by_key(|(_, loss)| std::cmp::Reverse(*loss));
    let mut used: BTreeSet<usize> = BTreeSet::new();
    let mut total = 0u32;
    for (edges, loss) in losses {
        let fresh = edges.iter().filter(|index| !used.contains(index)).count();
        let fresh = saturated_u32(fresh);
        if fresh > 0 {
            total = total.saturating_add(loss.min(fresh));
            used.extend(edges);
        }
    }

    total
}

fn saturated_u32(value: usize) -> u32 {
    match u32::try_from(value) {
        Ok(value) => value,
        Err(_) => u32::MAX,
    }
}

fn mutually_exclusive(left: &Provenance, right: &Provenance) -> bool {
    let groups = collect_groups(std::slice::from_ref(left));
    for group in groups {
        let left_arms: BTreeSet<u64> = left
            .iter()
            .filter(|(candidate, _)| *candidate == group)
            .map(|(_, arm)| *arm)
            .collect();
        let right_arms: BTreeSet<u64> = right
            .iter()
            .filter(|(candidate, _)| *candidate == group)
            .map(|(_, arm)| *arm)
            .collect();

        if !right_arms.is_empty() && left_arms.is_disjoint(&right_arms) {
            return true;
        }
    }

    false
}

fn push_once(errors: &mut Vec<Issue>, code: &'static str, node: Option<NodeId>) {
    let exists = errors
        .iter()
        .any(|issue| issue.code == code && issue.node == node);
    if !exists {
        errors.push(Issue::new(code, node));
    }
}
