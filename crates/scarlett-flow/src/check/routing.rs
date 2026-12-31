use crate::graph::{Graph, Rule};
use crate::ids::NodeId;

use super::Issue;

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let mut owned = vec![false; graph.edges.len()];

    for (node_index, node) in graph.nodes.iter().enumerate() {
        let node_id = NodeId::new(node_index as u32);
        if node.groups.is_empty() {
            if graph.edges.iter().any(|edge| edge.from == node_id) {
                push_once(errors, "EmptyGroup", Some(node_id));
            }
            continue;
        }

        for group in &node.groups {
            if group.tiers.is_empty() {
                push_once(errors, "EmptyGroup", Some(node_id));
                continue;
            }
            let mut unconditional_first_seen = false;
            for (tier_index, tier) in group.tiers.iter().enumerate() {
                if tier.edges.is_empty() {
                    push_once(errors, "EmptyGroup", Some(node_id));
                }
                let mut unconditional = false;
                for edge_id in &tier.edges {
                    let index = edge_id.as_usize();
                    let Some(edge) = graph.edges.get(index) else {
                        push_once(errors, "UnknownEdge", Some(node_id));
                        continue;
                    };
                    if edge.from != node_id {
                        push_once(errors, "InvalidEdge", Some(node_id));
                    }
                    if owned.get(index).copied().unwrap_or(false) {
                        push_once(errors, "DuplicateEdge", Some(node_id));
                    } else if let Some(slot) = owned.get_mut(index) {
                        *slot = true;
                    }
                    if edge.when.is_none() {
                        if unconditional && tier.rule == Rule::First {
                            push_once(errors, "UnconditionalArm", Some(node_id));
                        }
                        unconditional = true;
                    } else if unconditional && tier.rule == Rule::First {
                        push_once(errors, "UnconditionalArm", Some(node_id));
                    }
                    if edge.restart && edge.back {
                        push_once(errors, "InvalidEdge", Some(node_id));
                    }
                    if edge.restart && node.groups.len() != 1 {
                        push_once(errors, "RestartGroups", Some(node_id));
                    }
                    if matches!(tier.rule, Rule::HighestWeight | Rule::WeightedRandom)
                        && edge.weight == 0
                    {
                        push_once(errors, "InvalidSettings", Some(node_id));
                    }
                }
                if tier.rule == Rule::First && unconditional {
                    if unconditional_first_seen || tier_index + 1 < group.tiers.len() {
                        push_once(errors, "UnconditionalArm", Some(node_id));
                    }
                    unconditional_first_seen = true;
                }
            }
        }
    }

    for (index, edge) in graph.edges.iter().enumerate() {
        if !owned[index] {
            push_once(errors, "InvalidEdge", Some(edge.from));
        }
    }
}

fn push_once(errors: &mut Vec<Issue>, code: &'static str, node: Option<NodeId>) {
    if !errors
        .iter()
        .any(|issue| issue.code == code && issue.node == node)
    {
        errors.push(Issue::new(code, node));
    }
}
