use super::*;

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
    let failed = !node.tolerates_failure
        && firing.outcome.as_ref().is_some_and(|outcome| outcome.status.failed());
    propose_groups(s, node, &context, &|edge| {
        !failed || s.live().graph().nodes.get(edge.to.as_usize())
            .is_some_and(|target| target.kind != "publish")
    }, errors)
}

pub(super) fn propose_groups(
    s: &State,
    node: &Node,
    context: &env::Context<'_>,
    keep: &dyn Fn(&Edge) -> bool,
    errors: &mut Vec<ErrorKind>,
) -> Result<Vec<Proposal>, ErrorKind> {
    let mut proposals = Vec::with_capacity(node.groups.len());
    for (group_index, group) in node.groups.iter().enumerate() {
        let proposal = propose_group(s, group_index, group, context, keep, errors)?;
        proposals.push(proposal);
    }
    Ok(proposals)
}

fn propose_group(
    s: &State,
    group_index: usize,
    group: &Group,
    context: &env::Context<'_>,
    keep: &dyn Fn(&Edge) -> bool,
    errors: &mut Vec<ErrorKind>,
) -> Result<Proposal, ErrorKind> {
    let selected = select_tier(s, group, context, keep, errors)?;
    let (tier, rule, candidates) = match selected {
        Some((tier_index, rule, candidates)) => {
            let tier = u32::try_from(tier_index).map_err(|_| ErrorKind::UnknownFiring)?;
            (Some(tier), rule, ordered(rule, candidates, s))
        }
        None => (None, Rule::First, Vec::new()),
    };
    Ok(Proposal {
        group: u32::try_from(group_index).map_err(|_| ErrorKind::UnknownFiring)?,
        tier,
        rule,
        candidates,
    })
}

fn select_tier(
    s: &State,
    group: &Group,
    context: &env::Context<'_>,
    keep: &dyn Fn(&Edge) -> bool,
    errors: &mut Vec<ErrorKind>,
) -> Result<Option<(usize, Rule, Vec<Candidate>)>, ErrorKind> {
    for (tier_index, tier) in group.tiers.iter().enumerate() {
        let candidates = collect_tier_candidates(s, tier, context, keep, errors)?;
        if let Some(candidates) = candidates {
            return Ok(Some((tier_index, tier.rule, candidates)));
        }
    }
    Ok(None)
}

fn collect_tier_candidates(
    s: &State,
    tier: &Tier,
    context: &env::Context<'_>,
    keep: &dyn Fn(&Edge) -> bool,
    errors: &mut Vec<ErrorKind>,
) -> Result<Option<Vec<Candidate>>, ErrorKind> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for edge_id in &tier.edges {
        let Some(edge) = s.live().graph().edges.get(edge_id.as_usize()) else {
            continue;
        };
        if !s.live().edge_active(edge.id) || !keep(edge) {
            continue;
        }
        if let Some(source) = edge.when.as_deref() {
            match env::eval(s, source, context) {
                Ok(value) => {
                    if !crate::expr::functions::truthy(&value) {
                        continue;
                    }
                }
                Err(kind) => {
                    errors.push(kind);
                    continue;
                }
            }
        }
        let candidate = to_candidate(s, edge, context)?;
        if tier.rule == Rule::LowestRank && candidate.rank.is_none() {
            continue;
        }
        if tier.rule == Rule::First {
            candidates.push(candidate);
            return Ok(Some(candidates));
        }
        candidates.push(candidate);
    }
    if candidates.is_empty() {
        Ok(None)
    } else {
        Ok(Some(candidates))
    }
}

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
        Value::Number(number) => number.as_i64().map(Some).ok_or(ErrorKind::Evaluation),
        Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Err(ErrorKind::Evaluation)
        }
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
        Rule::WeightedRandom | Rule::First => {}
        Rule::HighestWeight => ordered_by_weight(&mut candidates, s),
        Rule::LowestRank => ordered_by_rank(&mut candidates),
    }
    candidates
}

fn ordered_by_weight(candidates: &mut [Candidate], s: &State) {
    let mut best: Option<usize> = None;
    for (index, item) in candidates.iter().enumerate() {
        let better = match best.and_then(|previous| candidates.get(previous)) {
            None => true,
            Some(prior) => match item.weight.cmp(&prior.weight) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => node_name(s, item.target) < node_name(s, prior.target),
            },
        };
        if better {
            best = Some(index);
        }
    }
    move_winner_to_front(candidates, best);
}

fn ordered_by_rank(candidates: &mut [Candidate]) {
    let mut best: Option<usize> = None;
    for (index, item) in candidates.iter().enumerate() {
        let Some(rank) = item.rank else {
            continue;
        };
        let better = match best.and_then(|previous| candidates.get(previous)) {
            None => true,
            Some(prior) => prior.rank.is_some_and(|prior_rank| rank < prior_rank),
        };
        if better {
            best = Some(index);
        }
    }
    move_winner_to_front(candidates, best);
}

fn node_name(s: &State, target: NodeId) -> &str {
    let Some(node) = s.live().graph().nodes.get(target.as_usize()) else {
        return "";
    };
    &node.name
}

fn move_winner_to_front(candidates: &mut [Candidate], best: Option<usize>) {
    let Some(index) = best else {
        return;
    };
    let Some(prefix) = candidates.get_mut(..index.saturating_add(1)) else {
        return;
    };
    prefix.rotate_right(1);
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
    let groups = match s.issued_groups.get(&id) {
        Some(issued) => issued,
        None => &node.groups,
    };
    for (index, proposal) in firing.groups.iter().enumerate() {
        let choice = choices.get(index).ok_or(ErrorKind::InvalidRouting)?;
        let index = match u32::try_from(index) {
            Ok(index) => index,
            Err(_) => return Err(ErrorKind::InvalidRouting),
        };
        let validator = Validator {
            s,
            firing,
            groups,
            index,
            proposal,
            choice,
        };
        validate_group(&validator)?;
    }
    Ok(())
}

struct Validator<'a> {
    s: &'a State,
    firing: &'a Firing,
    groups: &'a [Group],
    index: u32,
    proposal: &'a Proposal,
    choice: &'a Choice,
}

fn validate_group(v: &Validator) -> Result<(), ErrorKind> {
    let group = validate_group_header(v)?;
    let explained = v
        .choice
        .reason
        .as_deref()
        .is_some_and(|reason| !reason.trim().is_empty());
    validate_trace_reason(v.s, v.firing, group, v.choice)?;
    if v.choice.blocked {
        if !explained || v.choice.edge.is_some() || v.choice.draw.is_some() {
            return Err(ErrorKind::InvalidRouting);
        }
        return Ok(());
    }
    let Some(edge) = v.choice.edge else {
        if !v.proposal.candidates.is_empty() || v.choice.draw.is_some() {
            return Err(ErrorKind::InvalidRouting);
        }
        return Ok(());
    };
    validate_edge_choice(v, group, edge, explained)
}

fn validate_group_header<'a>(v: &Validator<'a>) -> Result<&'a Group, ErrorKind> {
    if v.choice.group != v.index || v.proposal.group != v.index {
        return Err(ErrorKind::InvalidRouting);
    }
    let raw = match usize::try_from(v.index) {
        Ok(raw) => raw,
        Err(_) => return Err(ErrorKind::InvalidRouting),
    };
    let group = v.groups.get(raw).ok_or(ErrorKind::InvalidRouting)?;
    Ok(group)
}

fn validate_trace_reason(
    s: &State,
    firing: &Firing,
    group: &Group,
    choice: &Choice,
) -> Result<(), ErrorKind> {
    let Some(reason) = choice.reason.as_deref() else {
        return Ok(());
    };
    let Some(edges) = trace_edges(reason).map_err(|_| ErrorKind::InvalidRouting)? else {
        return Ok(());
    };
    for edge in &edges {
        let in_group = group.tiers.iter().any(|tier| tier.edges.contains(edge));
        if !in_group || (!s.issued_groups.contains_key(&firing.id) && !s.live().edge_active(*edge))
        {
            return Err(ErrorKind::InvalidRouting);
        }
    }
    Ok(())
}

fn validate_edge_choice(
    v: &Validator,
    group: &Group,
    edge: EdgeId,
    explained: bool,
) -> Result<(), ErrorKind> {
    if v.choice.draw.is_some() && v.proposal.rule != Rule::WeightedRandom {
        return Err(ErrorKind::InvalidRouting);
    }
    let in_group = group.tiers.iter().any(|tier| tier.edges.contains(&edge));
    if !in_group || (!v.s.issued_groups.contains_key(&v.firing.id) && !v.s.live().edge_active(edge))
    {
        return Err(ErrorKind::InvalidRouting);
    }
    let graph_edge =
        v.s.live()
            .graph()
            .edges
            .get(edge.as_usize())
            .ok_or(ErrorKind::InvalidRouting)?;
    if graph_edge.restart && (v.firing.cancelled || v.firing.killed || v.s.restart.is_some()) {
        return Err(ErrorKind::InvalidRouting);
    }
    if graph_edge.restart {
        return Ok(());
    }
    validate_edge_winner(v, edge, explained)
}

fn validate_edge_winner(v: &Validator, edge: EdgeId, explained: bool) -> Result<(), ErrorKind> {
    let graph_edge =
        v.s.live()
            .graph()
            .edges
            .get(edge.as_usize())
            .ok_or(ErrorKind::InvalidRouting)?;
    if graph_edge.restart && (v.firing.cancelled || v.firing.killed || v.s.restart.is_some()) {
        return Err(ErrorKind::InvalidRouting);
    }
    let candidate = v.proposal.candidates.iter().find(|item| item.edge == edge);
    if candidate.is_none() {
        if !explained || v.choice.draw.is_some() {
            return Err(ErrorKind::InvalidRouting);
        }
        return Ok(());
    }
    if v.proposal.rule == Rule::WeightedRandom {
        let Some(draw) = v.choice.draw else {
            return Err(ErrorKind::InvalidRouting);
        };
        if weighted_winner(&v.proposal.candidates, draw) != Some(edge) {
            return Err(ErrorKind::InvalidRouting);
        }
    } else if v.choice.draw.is_none()
        && v.proposal
            .candidates
            .first()
            .is_none_or(|winner| winner.edge != edge)
        && !explained
    {
        return Err(ErrorKind::InvalidRouting);
    }
    Ok(())
}

fn weighted_winner(candidates: &[Candidate], draw: u64) -> Option<EdgeId> {
    let mut total: u64 = 0;
    for candidate in candidates {
        total = total.checked_add(u64::from(candidate.weight))?;
    }
    if total == 0 {
        return None;
    }
    let mut remaining = draw % total;
    for candidate in candidates {
        let weight = u64::from(candidate.weight);
        if remaining < weight {
            return Some(candidate.edge);
        }
        remaining = remaining.checked_sub(weight)?;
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
    let mut edges: Vec<EdgeId> = Vec::with_capacity(entries.len());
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
