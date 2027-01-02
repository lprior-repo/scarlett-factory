use super::*;
use std::collections::BTreeSet;

const MAX_PARENT_HOPS: usize = 256;

fn items_value(s: &State, n: NodeId, g: u32, inputs: &[Token]) -> Result<Value, ErrorKind> {
    let node = s
        .live
        .graph()
        .nodes
        .get(n.as_usize())
        .ok_or(ErrorKind::Expansion)?;
    let fan = node.fanout.as_ref().ok_or(ErrorKind::Expansion)?;
    let context = env::inputs(s, n, g, inputs, 1);
    env::eval(s, &fan.items, &context)
}

fn item_list(value: Value) -> Result<Vec<Value>, ErrorKind> {
    if let Value::Array(values) = value {
        Ok(values)
    } else {
        Err(ErrorKind::Expansion)
    }
}

fn parallel_limit(requested: u32) -> usize {
    match usize::try_from(requested.max(1)) {
        Ok(limit) => limit,
        Err(_) => usize::MAX,
    }
}

fn fan_profile(node: Option<&Node>) -> (usize, bool) {
    match node.and_then(|node| node.fanout.as_ref()) {
        None => (1, false),
        Some(fan) => (parallel_limit(fan.max_parallel), fan.fail_fast),
    }
}

fn settled_chain(s: &State, band_index: usize, copy: usize, member: &[NodeId]) -> bool {
    let open_elsewhere = member.iter().any(|node| {
        s.slots
            .get(node.as_usize())
            .is_some_and(|slot| slot.open != 0)
            || super::splice::holds(s, *node)
    });
    if open_elsewhere {
        return false;
    }
    let parked_pending = member.iter().any(|node| {
        let Some(slot) = s.slots.get(node.as_usize()) else {
            return false;
        };
        slot.pending.values().any(|tokens| !tokens.is_empty())
            && s.parked.iter().any(|(parked, _)| {
                s.slots.get(parked.as_usize()).is_some_and(|parked_slot| {
                    parked_slot.band == Some(band_index) && parked_slot.copy == copy
                })
            })
    });
    if parked_pending {
        return false;
    }
    s.bands.iter().enumerate().all(|(index, nested)| {
        index == band_index || nested.active_count == 0 || !member.contains(&nested.parent)
    })
}

fn copy_settled(s: &State, band_index: usize, copy: usize) -> bool {
    let Some(band) = s.bands.get(band_index) else {
        return false;
    };
    let Some(member) = band.members.get(copy) else {
        return false;
    };
    settled_chain(s, band_index, copy, member)
}

fn release_band(s: &mut State, index: usize, copy: usize) -> bool {
    let settled = copy_settled(s, index, copy);
    let Some(band) = s.bands.get_mut(index) else {
        return false;
    };
    let was_active = matches!(band.active.get(copy), Some(true));
    if !settled || !was_active {
        return false;
    }
    let Some(active) = band.active.get_mut(copy) else {
        return false;
    };
    *active = false;
    band.active_count = band.active_count.saturating_sub(1);
    if let Some(closed) = band.closed.get_mut(copy) {
        *closed = true;
    }
    true
}

fn resume_parked(s: &mut State, o: &mut Out) -> bool {
    let mut resumed = false;
    let parked = s.parked.len();
    for _ in 0..parked {
        let Some((n, generation)) = s.parked.pop_front() else {
            break;
        };
        if permit(s, n) {
            tokens::resume(s, n, generation, o);
            resumed = true;
        } else {
            s.parked.push_back((n, generation));
        }
    }
    resumed
}

pub(super) fn promote(s: &mut State, o: &mut Out) -> bool {
    let mut released = false;
    let band_total = s.bands.len();
    for index in 0..band_total {
        let active_count = s.bands.get(index).map_or(0, |band| band.active_count);
        if active_count == 0 {
            continue;
        }
        let copies = s.bands.get(index).map_or(0, |band| band.members.len());
        for copy in 0..copies {
            if release_band(s, index, copy) {
                released = true;
            }
        }
    }
    if released {
        let resumed = resume_parked(s, o);
        released || resumed
    } else {
        false
    }
}

pub(super) fn permit(s: &mut State, n: NodeId) -> bool {
    let Some(slot) = s.slots.get(n.as_usize()) else {
        return false;
    };
    let Some(index) = slot.band else {
        return true;
    };
    let copy = slot.copy;
    let Some(band) = s.bands.get_mut(index) else {
        return false;
    };
    if matches!(band.active.get(copy), Some(true)) {
        return true;
    }
    if band.limit == usize::MAX || band.active_count < band.limit {
        if let Some(active) = band.active.get_mut(copy) {
            *active = true;
            band.active_count = band.active_count.saturating_add(1);
        }
        return true;
    }
    false
}

pub(super) fn failed(s: &mut State, mut n: NodeId, _o: &mut Out) {
    for _ in 0..MAX_PARENT_HOPS {
        let Some(slot) = s.slots.get(n.as_usize()) else {
            break;
        };
        let Some(parent) = fail_parent(s, slot.band, slot.added_by) else {
            break;
        };
        if parent >= n {
            break;
        }
        n = parent;
    }
}

fn fail_parent(
    s: &mut State,
    band_index: Option<usize>,
    added_by: Option<FiringId>,
) -> Option<NodeId> {
    if let Some(index) = band_index {
        if let Some(band) = s.bands.get_mut(index) {
            let parent = band.parent;
            let trigger = band.fail_fast && !band.failed;
            band.failed = true;
            if trigger {
                s.enqueue(Record::FailFast(parent));
            }
            return Some(parent);
        }
    }
    added_by.and_then(|id| s.firing(id)).map(|owner| owner.node)
}

fn own_input(s: &State, node: NodeId, inputs: Vec<Token>) -> Rc<Value> {
    let Some(token) = inputs.into_iter().next() else {
        return seed_payload(Vec::new());
    };
    if !token.payload.is_null() || !s.is_run_entry_token(node, &token) {
        return token.payload;
    }
    match s.context.get("input").map(std::borrow::Cow::Borrowed) {
        Some(input) => input.into_owned().into(),
        None => token.payload,
    }
}

fn seed_for(s: &State, node: NodeId, inputs: Vec<Token>) -> Rc<Value> {
    if s.rules.keeps_null_input() {
        own_input(s, node, inputs)
    } else {
        seed_payload(inputs)
    }
}

fn seed_payload(inputs: Vec<Token>) -> Rc<Value> {
    match inputs
        .iter()
        .find_map(|token| (!token.payload.is_null()).then(|| Rc::clone(&token.payload)))
    {
        Some(payload) => payload,
        None => Rc::new(Value::Null),
    }
}

fn admission_quota(s: &State, count: usize, payload: &Value) -> Result<(), ErrorKind> {
    let Some(seed_bytes) = super::quota::size(payload) else {
        return Ok(());
    };
    let remaining = crate::limits::MAX_LOG_BYTES.saturating_sub(s.log_bytes);
    if seed_bytes != 0 && count > remaining / seed_bytes {
        return Err(ErrorKind::Limit);
    }
    Ok(())
}

fn band_from_members(
    parent: NodeId,
    members: Vec<Vec<NodeId>>,
    limit: usize,
    fail_fast: bool,
    value: &[Value],
) -> Band {
    let count = members.len();
    Band {
        parent,
        members,
        limit,
        fail_fast,
        failed: false,
        active: vec![false; count],
        active_count: 0,
        closed: vec![false; count],
        items: value.iter().map(|item| Rc::new(item.to_owned())).collect(),
    }
}

fn link_slots(s: &mut State, band_index: usize, templates: &[NodeId], count: usize) {
    let State { bands, slots, .. } = s;
    let Some(band) = bands.get(band_index) else {
        return;
    };
    for (copy, member) in band.members.iter().enumerate().take(count) {
        for (template, node_id) in templates.iter().zip(member.iter()) {
            if let Ok([source, slot]) =
                slots.get_disjoint_mut([template.as_usize(), node_id.as_usize()])
            {
                slot.band = Some(band_index);
                slot.copy = copy;
                slot.cancelled = source.cancelled;
                slot.killed = source.killed;
                slot.added_by = source.added_by;
            }
        }
    }
}

fn emitted_tokens(
    s: &mut State,
    generation: u32,
    count: usize,
    payload: &mut Rc<Value>,
) -> Result<(), ErrorKind> {
    let Some(band_index) = s.bands.len().checked_sub(1) else {
        return Err(ErrorKind::Expansion);
    };
    for copy in 0..count {
        let Some(entry) = s
            .bands
            .get(band_index)
            .and_then(|band| band.members.get(copy))
            .and_then(|member| member.first().copied())
        else {
            return Err(ErrorKind::Expansion);
        };
        let last = copy.checked_add(1) == Some(count);
        let token = Token {
            edge: EdgeId::new(u32::MAX.saturating_sub(entry.get())),
            from: FiringId::new(0),
            generation,
            payload: if last {
                std::mem::replace(payload, Rc::new(Value::Null))
            } else {
                Rc::clone(payload)
            },
        };
        s.enqueue(Record::Emitted { to: entry, token });
    }
    Ok(())
}

fn emitted_exits(
    s: &mut State,
    generation: u32,
    exits: &[NodeId],
    shares: impl Iterator<Item = Rc<Value>>,
) {
    for (exit, payload) in exits.iter().zip(shares) {
        let token = Token {
            edge: EdgeId::new(u32::MAX.saturating_sub(exit.get())),
            from: FiringId::new(0),
            generation,
            payload,
        };
        s.enqueue(Record::Emitted { to: *exit, token });
    }
}

fn evaluated_items(
    s: &State,
    n: NodeId,
    generation: u32,
    inputs: &[Token],
) -> Result<(Vec<Value>, Rc<Value>), ErrorKind> {
    let value = items_value(s, n, generation, inputs).and_then(item_list)?;
    let payload = seed_for(s, n, inputs.to_vec());
    admission_quota(s, value.len(), &payload).map_err(|_| ErrorKind::Limit)?;
    Ok((value, payload))
}

fn grown_entries(s: &mut State, piece: &mut super::region::Piece) -> Result<(), ErrorKind> {
    let mut entries: Vec<NodeId> = piece
        .members
        .iter()
        .filter_map(|member| member.first().copied())
        .collect();
    if entries.len() != piece.members.len() {
        return Err(ErrorKind::Expansion);
    }
    entries.extend(piece.exits.iter().copied());
    let growth = std::mem::take(&mut piece.growth);
    let old = s
        .live
        .grow_reversible(growth, entries)
        .map_err(|_| ErrorKind::Expansion)?;
    s.remember_growth(old);
    s.resize();
    Ok(())
}

fn install_band(
    s: &mut State,
    n: NodeId,
    piece: &mut super::region::Piece,
    value: &[Value],
) -> Result<Vec<Vec<NodeId>>, ErrorKind> {
    let node = s
        .live
        .graph()
        .nodes
        .get(n.as_usize())
        .ok_or(ErrorKind::Expansion)?;
    let (limit, fail_fast) = fan_profile(Some(node));
    let expanded_members: Vec<Vec<NodeId>> = piece
        .members
        .iter()
        .map(|member| member.iter().copied().collect())
        .collect();
    let band = band_from_members(
        n,
        std::mem::take(&mut piece.members),
        limit,
        fail_fast,
        value,
    );
    s.bands.push(band);
    let band_index = s.bands.len().checked_sub(1).ok_or(ErrorKind::Expansion)?;
    link_slots(s, band_index, &piece.templates, value.len());
    Ok(expanded_members)
}

pub(super) fn empty_fan_rules(s: &State) -> bool {
    s.rules().at_least(super::rules::RulesVersion::EMPTY_FAN)
}

struct Route {
    exit: NodeId,
    generation: u32,
    payload: Rc<Value>,
}

fn winner(proposal: &Proposal) -> Result<Option<&Candidate>, ErrorKind> {
    let Some(first) = proposal.candidates.first() else {
        return Ok(None);
    };
    if proposal.rule == Rule::WeightedRandom && proposal.candidates.len() > 1 {
        return Err(ErrorKind::InvalidRouting);
    }
    if first.restart {
        return Err(ErrorKind::InvalidRouting);
    }
    Ok(Some(first))
}

fn route_payload(
    s: &State,
    edge: &Edge,
    context: &env::Context<'_>,
    errors: &mut Vec<ErrorKind>,
) -> Rc<Value> {
    let Some(source) = edge.map.as_deref() else {
        return Rc::new(Value::Array(Vec::new()));
    };
    match env::eval(s, source, context) {
        Ok(value) => Rc::new(value),
        Err(kind) => {
            errors.push(kind);
            Rc::new(Value::Null)
        }
    }
}

fn empty_routes(
    s: &State,
    generation: u32,
    inputs: &[Token],
    region: &BTreeSet<NodeId>,
    errors: &mut Vec<ErrorKind>,
) -> Result<Vec<Route>, ErrorKind> {
    let graph = s.live().graph();
    let outcome = Outcome::new(Status::Success, Value::Array(Vec::new()));
    let keep = |edge: &Edge| !region.contains(&edge.to);
    let mut routes: Vec<Route> = Vec::new();
    for source in region {
        let node = graph
            .nodes
            .get(source.as_usize())
            .ok_or(ErrorKind::Expansion)?;
        let context = env::settled(s, *source, generation, inputs, &outcome);
        let proposals = super::choose::propose_groups(s, node, &context, &keep, errors)?;
        for (group, proposal) in node.groups.iter().zip(proposals.iter()) {
            let Some(candidate) = winner(proposal)? else {
                let reachable = group
                    .tiers
                    .iter()
                    .flat_map(|tier| tier.edges.iter())
                    .filter_map(|id| graph.edges.get(id.as_usize()))
                    .any(|edge| s.live().edge_active(edge.id) && keep(edge));
                if group.fallthrough_error && reachable {
                    errors.push(ErrorKind::Fallthrough);
                }
                continue;
            };
            let edge = graph
                .edges
                .get(candidate.edge.as_usize())
                .ok_or(ErrorKind::InvalidRouting)?;
            let routed_generation = generation.saturating_add(u32::from(edge.back));
            if routes
                .iter()
                .any(|route| route.exit == edge.to && route.generation == routed_generation)
            {
                continue;
            }
            routes.push(Route {
                exit: edge.to,
                generation: routed_generation,
                payload: route_payload(s, edge, &context, errors),
            });
        }
    }
    Ok(routes)
}

fn quorum_shortfall(s: &State, routes: &[Route], region: &BTreeSet<NodeId>) -> Option<ErrorKind> {
    let graph = s.live().graph();
    routes.iter().find_map(|route| {
        let node = graph.nodes.get(route.exit.as_usize())?;
        let Join::Quorum(needed) = node.join else {
            return None;
        };
        let remaining = graph
            .edges
            .iter()
            .filter(|edge| edge.to == route.exit && s.live().edge_active(edge.id))
            .filter(|edge| !region.contains(&edge.from))
            .count();
        let available = match u32::try_from(remaining) {
            Ok(value) => value,
            Err(_) => u32::MAX,
        };
        if needed > 1 && needed > available {
            return Some(ErrorKind::QuorumUnreachable {
                node: route.exit,
                needed,
                available,
            });
        }
        None
    })
}

fn emit_routes(s: &mut State, routes: Vec<Route>, o: &mut Out) {
    for route in routes {
        let token = Token {
            edge: Token::empty_fan_edge(route.exit),
            from: FiringId::new(0),
            generation: route.generation,
            payload: route.payload,
        };
        s.enqueue(Record::Emitted {
            to: route.exit,
            token,
        });
    }
}

fn install_empty(
    s: &mut State,
    n: NodeId,
    generation: u32,
    inputs: &[Token],
    o: &mut Out,
) -> Result<(), ErrorKind> {
    let mut piece = super::region::piece(s, n, 0)?;
    let region: BTreeSet<NodeId> = piece.growth.withdraw_nodes.iter().copied().collect();
    let mut errors = Vec::new();
    let routes = empty_routes(s, generation, inputs, &region, &mut errors)?;
    for kind in errors {
        s.error(kind, o);
    }
    if let Some(shortfall) = quorum_shortfall(s, &routes, &region) {
        s.error(shortfall, o);
        return Ok(());
    }
    grown_entries(s, &mut piece)?;
    install_band(s, n, &mut piece, &[])?;
    s.enqueue(Record::Expanded {
        node: n,
        generation,
        copies: Vec::new(),
        items: Rc::new(Value::Array(Vec::new())),
    });
    emit_routes(s, routes, o);
    super::tokens::recheck_pending(s, o);
    Ok(())
}

fn install(
    s: &mut State,
    n: NodeId,
    generation: u32,
    value: Vec<Value>,
    mut payload: Rc<Value>,
) -> Result<(), ErrorKind> {
    let count = value.len();
    let mut piece = super::region::piece(s, n, count)?;
    if piece.members.len() != count {
        return Err(ErrorKind::Expansion);
    }
    grown_entries(s, &mut piece)?;
    let copies = install_band(s, n, &mut piece, &value)?;
    let whole: Rc<Value> = Value::Array(value).into();
    let mut shares = std::iter::repeat_n(whole, piece.exits.len() + 1);
    let items = shares.next().ok_or(ErrorKind::Expansion)?;
    s.enqueue(Record::Expanded {
        node: n,
        generation,
        copies,
        items,
    });
    if count == 0 {
        emitted_exits(s, generation, &piece.exits, shares);
        return Ok(());
    }
    emitted_tokens(s, generation, count, &mut payload).map_err(|_| ErrorKind::Expansion)
}

pub(super) fn expand(s: &mut State, n: NodeId, generation: u32, inputs: Vec<Token>, o: &mut Out) {
    let result = evaluated_items(s, n, generation, &inputs).and_then(|(value, payload)| {
        if value.is_empty() && empty_fan_rules(s) {
            install_empty(s, n, generation, &inputs, o)
        } else {
            install(s, n, generation, value, payload)
        }
    });
    if let Err(kind) = result {
        s.error(kind, o);
    }
}
