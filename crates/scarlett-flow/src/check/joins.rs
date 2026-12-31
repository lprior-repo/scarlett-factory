use std::collections::{HashMap, HashSet};

use petgraph::algo::toposort;

use crate::graph::{Graph, Join};
use crate::ids::NodeId;

use super::Issue;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let mut edge_choice = vec![None; graph.edges.len()];

    for (group_index, node) in graph.nodes.iter().enumerate() {
        for (local_group, group) in node.groups.iter().enumerate() {
            let mut arms = Vec::new();
            for tier in &group.tiers {
                for edge_id in &tier.edges {
                    let index = edge_id.as_usize();
                    if index < graph.edges.len() && !arms.contains(&index) {
                        arms.push(index);
                    }
                }
            }
            if arms.len() < 2 {
                continue;
            }
            for (arm, edge_index) in arms.into_iter().enumerate() {
                let label = ((group_index as u64) << 32) | local_group as u64;
                let arm_label = (label, arm as u64);
                if let Some(choice) = edge_choice.get_mut(edge_index) {
                    *choice = Some(arm_label);
                }
            }
        }
    }

    let mut incoming = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        if !edge.back && !edge.restart {
            if let Some(destination) = incoming.get_mut(edge.to.as_usize()) {
                destination.push(edge);
            }
        }
    }
    let network = super::topology::network(graph, false);
    let order = toposort(&network, None).unwrap_or_default();
    let mut must = vec![HashSet::new(); graph.nodes.len()];
    for index in order {
        let node_index = index.index();
        if graph
            .entries
            .iter()
            .any(|entry| entry.as_usize() == node_index)
        {
            continue;
        }
        let Some(edges) = incoming.get(node_index) else {
            continue;
        };
        if edges.is_empty() {
            continue;
        }
        let mut candidates = Vec::with_capacity(edges.len());
        for edge in edges {
            let mut candidate: HashSet<(u64, u64)> = match must.get(edge.from.as_usize()) {
                Some(provenance) => provenance.iter().copied().collect(),
                None => continue,
            };
            if let Some(choice) = edge_choice.get(edge.id.as_usize()).and_then(|item| *item) {
                candidate.insert(choice);
            }
            candidates.push(candidate);
        }
        let Some(node) = graph.nodes.get(node_index) else {
            continue;
        };
        let join = node.join;
        let next = match join {
            Join::All => candidates.into_iter().flatten().collect(),
            Join::Any => any_provenance(&candidates),
            Join::Quorum(required) => {
                let threshold = candidates
                    .len()
                    .saturating_sub(required as usize)
                    .saturating_add(1);
                let mut counts = HashMap::new();
                for candidate in &candidates {
                    for label in candidate {
                        let count = counts.entry(*label).or_insert(0usize);
                        *count = count.saturating_add(1);
                    }
                }
                counts
                    .into_iter()
                    .filter_map(|(label, count)| (count >= threshold).then_some(label))
                    .collect()
            }
        };
        if let Some(destination) = must.get_mut(node_index) {
            *destination = next;
        }
    }

    for (node_index, node) in graph.nodes.iter().enumerate() {
        let Some(incoming) = incoming.get(node_index) else {
            continue;
        };
        let join = node.join;
        let required = match join {
            Join::All => incoming.len() as u32,
            Join::Any => continue,
            Join::Quorum(value) => value,
        };
        if matches!(join, Join::Quorum(_)) && (required == 0 || required > incoming.len() as u32) {
            push_once(
                errors,
                "InvalidQuorum",
                Some(NodeId::new(node_index as u32)),
            );
            continue;
        }
        if incoming.len() < 2 {
            continue;
        }

        let mut edge_labels = Vec::with_capacity(incoming.len());
        for edge in incoming {
            let Some(source) = must.get(edge.from.as_usize()) else {
                continue;
            };
            let mut provenance: HashSet<(u64, u64)> = source.iter().copied().collect();
            if let Some(choice) = edge_choice.get(edge.id.as_usize()).and_then(|item| *item) {
                provenance.insert(choice);
            }
            edge_labels.push(provenance);
        }

        let mutually_exclusive = |left: &HashSet<(u64, u64)>, right: &HashSet<(u64, u64)>| {
            let groups = left.iter().map(|(group, _)| *group).collect::<HashSet<_>>();
            groups.into_iter().any(|group| {
                let left_arms = left
                    .iter()
                    .filter(|(candidate, _)| *candidate == group)
                    .map(|(_, arm)| *arm)
                    .collect::<HashSet<_>>();
                let right_arms = right
                    .iter()
                    .filter(|(candidate, _)| *candidate == group)
                    .map(|(_, arm)| *arm)
                    .collect::<HashSet<_>>();
                !right_arms.is_empty() && left_arms.is_disjoint(&right_arms)
            })
        };

        let has_choice = edge_labels.iter().any(|set| !set.is_empty());
        if matches!(join, Join::All) && has_choice {
            let mut groups = HashSet::new();
            for set in &edge_labels {
                for (group, _) in set {
                    groups.insert(*group);
                }
            }
            let impossible = groups.into_iter().any(|group| {
                let constrained = edge_labels
                    .iter()
                    .filter(|set| set.iter().any(|(candidate, _)| *candidate == group))
                    .collect::<Vec<_>>();
                let unconstrained = edge_labels.len() - constrained.len();
                let max_arm = constrained
                    .iter()
                    .flat_map(|set| set.iter())
                    .filter(|(candidate, _)| *candidate == group)
                    .map(|(_, arm)| {
                        constrained
                            .iter()
                            .filter(|set| set.contains(&(group, *arm)))
                            .count()
                    })
                    .max()
                    .unwrap_or(0);
                max_arm.saturating_add(unconstrained) < edge_labels.len()
            });
            if impossible {
                push_once(
                    errors,
                    "ImpossibleJoin",
                    Some(NodeId::new(node_index as u32)),
                );
                continue;
            }
        }

        if let Join::Quorum(_) = join {
            let mut upper_bound = incoming.len() as u32;
            if required == incoming.len() as u32
                && edge_labels.iter().enumerate().any(|(left, left_set)| {
                    edge_labels
                        .iter()
                        .skip(left.saturating_add(1))
                        .any(|right_set| mutually_exclusive(left_set, right_set))
                })
            {
                push_once(
                    errors,
                    "ImpossibleJoin",
                    Some(NodeId::new(node_index as u32)),
                );
                continue;
            }
            let mut groups = HashSet::new();
            for provenance in &edge_labels {
                for (group, _) in provenance {
                    groups.insert(*group);
                }
            }
            let mut losses = Vec::new();
            for group in groups {
                let constrained = edge_labels
                    .iter()
                    .enumerate()
                    .filter(|(_, set)| set.iter().any(|(candidate, _)| *candidate == group))
                    .collect::<Vec<_>>();
                let unconstrained = edge_labels.len() - constrained.len();
                let max_arm = constrained
                    .iter()
                    .flat_map(|(_, set)| set.iter())
                    .filter(|(candidate, _)| *candidate == group)
                    .map(|(_, arm)| {
                        constrained
                            .iter()
                            .filter(|(_, set)| set.contains(&(group, *arm)))
                            .count() as u32
                    })
                    .max()
                    .unwrap_or(0);
                losses.push((
                    constrained,
                    (edge_labels.len() as u32)
                        .saturating_sub(unconstrained as u32)
                        .saturating_sub(max_arm),
                ));
            }
            losses.sort_by_key(|(_, loss)| std::cmp::Reverse(*loss));
            let mut used = HashSet::new();
            let mut total_loss = 0u32;
            for (edges, loss) in losses {
                let fresh = edges
                    .iter()
                    .filter(|(index, _)| !used.contains(index))
                    .count() as u32;
                if fresh > 0 {
                    total_loss = total_loss.saturating_add(loss.min(fresh));
                    used.extend(edges.into_iter().map(|(index, _)| index));
                }
            }
            upper_bound = upper_bound.saturating_sub(total_loss);
            if required > upper_bound {
                push_once(
                    errors,
                    "ImpossibleJoin",
                    Some(NodeId::new(node_index as u32)),
                );
            }
        }
    }
}

fn any_provenance(sets: &[HashSet<(u64, u64)>]) -> HashSet<(u64, u64)> {
    let Some(first) = sets.first() else {
        return HashSet::new();
    };
    let groups = first
        .iter()
        .map(|(group, _)| *group)
        .filter(|group| {
            sets.iter()
                .all(|set| set.iter().any(|(candidate, _)| candidate == group))
        })
        .collect::<HashSet<_>>();
    sets.iter()
        .flat_map(|set| set.iter().copied())
        .filter(|(group, _)| groups.contains(group))
        .collect()
}

fn push_once(errors: &mut Vec<Issue>, code: &'static str, node: Option<NodeId>) {
    if !errors
        .iter()
        .any(|issue| issue.code == code && issue.node == node)
    {
        errors.push(Issue::new(code, node));
    }
}
