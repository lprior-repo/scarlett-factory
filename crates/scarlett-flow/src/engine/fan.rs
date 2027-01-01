use super::*;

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

pub(super) fn expand(s: &mut State, n: NodeId, generation: u32, inputs: Vec<Token>, o: &mut Out) {
    let value = match items_value(s, n, generation, &inputs).and_then(item_list) {
        Ok(value) => value,
        Err(kind) => {
            s.error(kind, o);
            return;
        }
    };
    let count = value.len();
    let payload = seed_for(s, n, inputs);
    if admission_quota(s, count, &payload).is_err() {
        s.error(ErrorKind::Limit, o);
        return;
    }
    let super::region::Piece {
        growth,
        templates,
        members,
    } = match super::region::piece(s, n, count) {
        Ok(piece) => piece,
        Err(kind) => {
            s.error(kind, o);
            return;
        }
    };
    if members.len() != count {
        s.error(ErrorKind::Expansion, o);
        return;
    }
    let entries: Vec<NodeId> = members
        .iter()
        .filter_map(|member| member.first().copied())
        .collect();
    if entries.len() != count {
        s.error(ErrorKind::Expansion, o);
        return;
    }
    let old = match s.live.grow_reversible(growth, entries) {
        Ok(old) => old,
        Err(_) => {
            s.error(ErrorKind::Expansion, o);
            return;
        }
    };
    s.remember_growth(old);
    s.resize();
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        s.error(ErrorKind::Expansion, o);
        return;
    };
    let (limit, fail_fast) = fan_profile(Some(node));
    let expanded_members: Vec<Vec<NodeId>> = members.iter().map(|member| member.to_vec()).collect();
    let band = band_from_members(n, members, limit, fail_fast, &value);
    s.bands.push(band);
    let Some(band_index) = s.bands.len().checked_sub(1) else {
        s.error(ErrorKind::Expansion, o);
        return;
    };
    link_slots(s, band_index, &templates, count);
    s.enqueue(Record::Expanded {
        node: n,
        generation,
        copies: expanded_members,
        items: Rc::new(Value::Array(value)),
    });
    let mut payload = payload;
    if emitted_tokens(s, generation, count, &mut payload).is_err() {
        s.error(ErrorKind::Expansion, o);
        return;
    }
}
