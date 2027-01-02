use crate::graph::{Graph, Node, Rule};
use crate::ids::{EdgeId, NodeId};

use super::Issue;

struct Scan<'a> {
    graph: &'a Graph,
    owned: &'a mut [bool],
    errors: &'a mut Vec<Issue>,
    single_group: bool,
}

pub(super) fn inspect(graph: &Graph, errors: &mut Vec<Issue>, _warnings: &mut Vec<Issue>) {
    let mut owned = vec![false; graph.edges.len()];
    let mut scan = Scan {
        graph,
        owned: owned.as_mut_slice(),
        errors,
        single_group: false,
    };
    for (index, node) in graph.nodes.iter().enumerate() {
        let raw_id = match u32::try_from(index) {
            Ok(value) => value,
            Err(_) => u32::MAX,
        };
        let id = NodeId::new(raw_id);
        check_node(&mut scan, id, node);
    }
    for (edge_index, edge) in scan.graph.edges.iter().enumerate() {
        let claimed = match scan.owned.get(edge_index) {
            Some(value) => *value,
            None => true,
        };
        if !claimed {
            push_once(scan.errors, "InvalidEdge", Some(edge.from));
        }
    }
}

fn check_node(scan: &mut Scan<'_>, node_id: NodeId, node: &Node) {
    scan.single_group = node.groups.len() == 1;
    if node.groups.is_empty() {
        if scan.graph.edges.iter().any(|edge| edge.from == node_id) {
            push_once(scan.errors, "EmptyGroup", Some(node_id));
        }
        return;
    }
    for group in &node.groups {
        check_group(scan, node_id, group);
    }
}

fn check_group(scan: &mut Scan<'_>, node_id: NodeId, group: &crate::graph::Group) {
    if group.tiers.is_empty() {
        push_once(scan.errors, "EmptyGroup", Some(node_id));
        return;
    }
    let mut first_seen = false;
    for (tier_index, tier) in group.tiers.iter().enumerate() {
        let has_later = tier_index
            .checked_add(1)
            .is_some_and(|next| next < group.tiers.len());
        check_tier(scan, node_id, tier, has_later, &mut first_seen);
    }
}

fn check_tier(
    scan: &mut Scan<'_>,
    node_id: NodeId,
    tier: &crate::graph::Tier,
    has_later: bool,
    first_seen: &mut bool,
) {
    if tier.edges.is_empty() {
        push_once(scan.errors, "EmptyGroup", Some(node_id));
    }
    let mut unconditional = false;
    for edge_id in &tier.edges {
        let index = edge_id.as_usize();
        let found = scan.graph.edges.get(index);
        check_edge(scan, found, *edge_id, node_id);
        if let Some(edge) = found {
            if edge.when.is_none() {
                if unconditional && tier.rule == Rule::First {
                    push_once(scan.errors, "UnconditionalArm", Some(node_id));
                }
                unconditional = true;
            } else if unconditional && tier.rule == Rule::First {
                push_once(scan.errors, "UnconditionalArm", Some(node_id));
            }
            if weight_rule(tier.rule) && edge.weight == 0 {
                push_once(scan.errors, "InvalidSettings", Some(node_id));
            }
        }
    }
    if tier.rule == Rule::First && unconditional {
        if *first_seen || has_later {
            push_once(scan.errors, "UnconditionalArm", Some(node_id));
        }
        *first_seen = true;
    }
}

fn check_edge(
    scan: &mut Scan<'_>,
    found: Option<&crate::graph::Edge>,
    edge_id: EdgeId,
    node_id: NodeId,
) {
    let Some(edge) = found else {
        push_once(scan.errors, "UnknownEdge", Some(node_id));
        return;
    };
    if edge.from != node_id {
        push_once(scan.errors, "InvalidEdge", Some(node_id));
    }
    let index = edge_id.as_usize();
    let seen = match scan.owned.get(index) {
        Some(value) => *value,
        None => false,
    };
    if seen {
        push_once(scan.errors, "DuplicateEdge", Some(node_id));
    } else if let Some(slot) = scan.owned.get_mut(index) {
        *slot = true;
    }
    if edge.restart && edge.back {
        push_once(scan.errors, "InvalidEdge", Some(node_id));
    }
    if edge.restart && !scan.single_group {
        push_once(scan.errors, "RestartGroups", Some(node_id));
    }
}

fn weight_rule(rule: Rule) -> bool {
    match rule {
        Rule::HighestWeight | Rule::WeightedRandom => true,
        Rule::First | Rule::LowestRank => false,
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
