use super::*;

fn parse_rank(
    s: &State,
    source: Option<&String>,
    context: &env::Context<'_>,
) -> Result<Option<i64>, ErrorKind> {
    let Some(source) = source else {
        return Ok(None);
    };
    let value = env::eval(s, source, context)?;
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => number.as_i64().ok_or(ErrorKind::Evaluation).map(Some),
        _ => Err(ErrorKind::Evaluation),
    }
}

fn to_candidate(
    s: &State,
    edge: &crate::graph::Edge,
    context: &env::Context<'_>,
) -> Result<Candidate, ErrorKind> {
    let rank = parse_rank(s, edge.rank.as_ref(), context)?;
    Ok(Candidate {
        edge: edge.id,
        weight: edge.weight,
        target: edge.to,
        rank,
        restart: edge.restart,
    })
}

fn ordered(rule: Rule, mut candidates: Vec<Candidate>, s: &State) -> Vec<Candidate> {
    match rule {
        Rule::WeightedRandom | Rule::First => candidates,
        Rule::HighestWeight => {
            let names = |target: NodeId| {
                s.live()
                    .graph()
                    .nodes
                    .get(target.as_usize())
                    .map_or("", |node| node.name.as_str())
            };
            let mut best: Option<usize> = None;
            for (index, item) in candidates.iter().enumerate() {
                let better = match best {
                    None => true,
                    Some(previous) => {
                        let prior = &candidates[previous];
                        item.weight > prior.weight
                            || (item.weight == prior.weight
                                && names(item.target) < names(prior.target))
                    }
                };
                if better {
                    best = Some(index);
                }
            }
            move_winner_to_front(&mut candidates, best);
            candidates
        }
        Rule::LowestRank => {
            let mut best: Option<usize> = None;
            for (index, item) in candidates.iter().enumerate() {
                let Some(rank) = item.rank else { continue };
                let better = best.is_none()
                    || best.map_or(true, |previous| {
                        rank < candidates[previous].rank.unwrap_or(i64::MAX)
                    });
                if better {
                    best = Some(index);
                }
            }
            move_winner_to_front(&mut candidates, best);
            candidates
        }
    }
}

fn move_winner_to_front(candidates: &mut [Candidate], best: Option<usize>) {
    if let Some(index) = best {
        candidates[..=index].rotate_right(1);
    }
}

pub(super) fn propose(
    s: &State,
    id: FiringId,
    errors: &mut Vec<ErrorKind>,
) -> Result<Vec<Proposal>, ErrorKind> {
    let firing = s.firing(id).ok_or(ErrorKind::UnknownFiring)?;
    let node = s
        .live()
        .graph()
        .nodes
        .get(firing.node.as_usize())
        .ok_or(ErrorKind::UnknownFiring)?;
    let context = env::after(s, id)?;
    let mut proposals = Vec::with_capacity(node.groups.len());
    for (group_index, group) in node.groups.iter().enumerate() {
        let mut selected = None;
        for (tier_index, tier) in group.tiers.iter().enumerate() {
            let mut candidates = None;
            for edge_id in &tier.edges {
                let Some(edge) = s.live().graph().edges.get(edge_id.as_usize()) else {
                    continue;
                };
                if !s.live().edge_active(edge.id) {
                    continue;
                }
                if let Some(source) = edge.when.as_deref() {
                    let value = match env::eval(s, source, &context) {
                        Ok(value) => value,
                        Err(kind) => {
                            errors.push(kind);
                            continue;
                        }
                    };
                    if !crate::expr::functions::truthy(&value) {
                        continue;
                    }
                }
                let candidate = to_candidate(s, edge, &context)?;
                if tier.rule == Rule::LowestRank && candidate.rank.is_none() {
                    continue;
                }
                if tier.rule == Rule::First {
                    let mut first = Vec::with_capacity(1);
                    first.push(candidate);
                    candidates = Some(first);
                    break;
                }
                candidates.get_or_insert_with(Vec::new).push(candidate);
            }
            if let Some(candidates) = candidates {
                selected = Some((tier_index, tier.rule, candidates));
                break;
            }
        }
        let (tier, rule, candidates) = match selected {
            Some((tier_index, rule, candidates)) => {
                (Some(tier_index as u32), rule, ordered(rule, candidates, s))
            }
            None => (None, Rule::First, Vec::new()),
        };
        proposals.push(Proposal {
            group: group_index as u32,
            tier,
            rule,
            candidates,
        });
    }
    Ok(proposals)
}

fn weighted_winner(candidates: &[Candidate], draw: u64) -> Option<EdgeId> {
    let total = candidates.iter().try_fold(0u64, |sum, candidate| {
        sum.checked_add(u64::from(candidate.weight))
    })?;
    if total == 0 {
        return None;
    }
    let mut remaining = draw % total;
    for candidate in candidates {
        let weight = u64::from(candidate.weight);
        if remaining < weight {
            return Some(candidate.edge);
        }
        remaining -= weight;
    }
    None
}

fn trace_edges(reason: &str) -> Result<Option<Vec<EdgeId>>, ()> {
    if !reason.trim_start().starts_with('[') {
        return Ok(None);
    }
    let value = serde_json::from_str::<Value>(reason).map_err(|_| ())?;
    let Some(entries) = value.as_array() else {
        return Ok(None);
    };
    let has_override = entries.iter().any(|entry| {
        entry
            .as_object()
            .is_some_and(|object| object.contains_key("override"))
    });
    if !has_override {
        return Ok(None);
    }
    let mut edges = Vec::with_capacity(entries.len());
    for entry in entries {
        let object = entry.as_object().ok_or(())?;
        if let Some(override_value) = object.get("override") {
            let override_value = override_value.as_object().ok_or(())?;
            let edge = override_value
                .get("edge")
                .and_then(Value::as_u64)
                .ok_or(())?;
            edges.push(EdgeId::new(u32::try_from(edge).map_err(|_| ())?));
        } else if object.is_empty() {
            return Err(());
        }
    }
    Ok(Some(edges))
}
pub(super) fn validate(s: &State, id: FiringId, choices: &[Choice]) -> Result<(), ErrorKind> {
    let firing = s.firing(id).ok_or(ErrorKind::UnknownFiring)?;
    if choices.len() != firing.groups.len() {
        return Err(ErrorKind::InvalidRouting);
    }
    let node = s
        .live()
        .graph()
        .nodes
        .get(firing.node.as_usize())
        .ok_or(ErrorKind::UnknownFiring)?;
    let issued = s.issued_groups.get(&id);
    let groups = issued.unwrap_or(&node.groups);
    for (index, (proposal, choice)) in firing.groups.iter().zip(choices).enumerate() {
        if choice.group != index as u32 || proposal.group != choice.group {
            return Err(ErrorKind::InvalidRouting);
        }
        let group = groups.get(index).ok_or(ErrorKind::InvalidRouting)?;
        let explained = choice
            .reason
            .as_deref()
            .is_some_and(|reason| !reason.trim().is_empty());
        if let Some(reason) = choice.reason.as_deref() {
            if let Some(edges) = trace_edges(reason).map_err(|_| ErrorKind::InvalidRouting)? {
                for edge in edges {
                    let in_group = group.tiers.iter().any(|tier| tier.edges.contains(&edge));
                    if !in_group || (issued.is_none() && !s.live().edge_active(edge)) {
                        return Err(ErrorKind::InvalidRouting);
                    }
                }
            }
        }
        if choice.blocked {
            if !explained || choice.edge.is_some() || choice.draw.is_some() {
                return Err(ErrorKind::InvalidRouting);
            }
            continue;
        }
        let Some(edge) = choice.edge else {
            if !proposal.candidates.is_empty() || choice.draw.is_some() {
                return Err(ErrorKind::InvalidRouting);
            }
            continue;
        };
        if choice.draw.is_some() && proposal.rule != Rule::WeightedRandom {
            return Err(ErrorKind::InvalidRouting);
        }
        let in_group = group.tiers.iter().any(|tier| tier.edges.contains(&edge));
        if !in_group || (issued.is_none() && !s.live().edge_active(edge)) {
            return Err(ErrorKind::InvalidRouting);
        }
        let graph_edge = s
            .live()
            .graph()
            .edges
            .get(edge.as_usize())
            .ok_or(ErrorKind::InvalidRouting)?;
        if graph_edge.restart && (firing.cancelled || firing.killed || s.restart.is_some()) {
            return Err(ErrorKind::InvalidRouting);
        }
        if graph_edge.restart {
            continue;
        }
        let candidate = proposal.candidates.iter().find(|item| item.edge == edge);
        if candidate.is_none() {
            if !explained || choice.draw.is_some() {
                return Err(ErrorKind::InvalidRouting);
            }
            continue;
        }
        if proposal.rule == Rule::WeightedRandom {
            let Some(draw) = choice.draw else {
                return Err(ErrorKind::InvalidRouting);
            };
            if weighted_winner(&proposal.candidates, draw) != Some(edge) {
                return Err(ErrorKind::InvalidRouting);
            }
        } else if choice.draw.is_none()
            && proposal
                .candidates
                .first()
                .is_none_or(|winner| winner.edge != edge)
            && !explained
        {
            return Err(ErrorKind::InvalidRouting);
        }
    }
    Ok(())
}
