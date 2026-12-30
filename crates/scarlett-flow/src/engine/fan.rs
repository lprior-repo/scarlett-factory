use super::*;

fn items_value(s: &State, n: NodeId, g: u32, inputs: &[Token]) -> Result<Value, ErrorKind> {
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        return Err(ErrorKind::Expansion);
    };
    let Some(fan) = node.fanout.as_ref() else {
        return Err(ErrorKind::Expansion);
    };
    let context = env::inputs(s, n, g, inputs, 1);
    env::eval(s, &fan.items, &context)
}

fn item_list(value: Value) -> Result<Vec<Value>, ErrorKind> {
    match value {
        Value::Array(values) => Ok(values),
        _ => Err(ErrorKind::Expansion),
    }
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
    let mut payload = inputs
        .into_iter()
        .find_map(|token| (!token.payload.is_null()).then_some(token.payload))
        .unwrap_or_else(|| Rc::new(Value::Null));
    let remaining = crate::limits::MAX_LOG_BYTES.saturating_sub(s.log_bytes);
    if let Some(seed_bytes) = super::quota::size(&payload) {
        if seed_bytes != 0 && count > remaining / seed_bytes {
            s.error(ErrorKind::Limit, o);
            return;
        }
    }
    let super::region::Piece {
        growth,
        templates,
        members,
    } = match super::region::piece(s.live(), n, count) {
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
    let fan = node.fanout.as_ref();
    let (limit, fail_fast) = fan.map_or((1, false), |f| {
        let limit = match usize::try_from(f.max_parallel.max(1)) {
            Ok(limit) => limit,
            Err(_) => usize::MAX,
        };
        (limit, f.fail_fast)
    });
    let band_index = s.bands.len();
    let expanded_members: Vec<Vec<NodeId>> = members
        .iter()
        .map(|member| member.iter().copied().collect())
        .collect();
    s.bands.push(Band {
        parent: n,
        members,
        limit,
        fail_fast,
        failed: false,
        active: vec![false; count],
        active_count: 0,
        closed: vec![false; count],
        items: value.iter().map(|item| Rc::new(item.to_owned())).collect(),
    });
    for (copy, member) in s.bands[band_index].members.iter().enumerate() {
        for (template, node_id) in templates.iter().zip(member) {
            if let Ok([source, slot]) = s
                .slots
                .get_disjoint_mut([template.as_usize(), node_id.as_usize()])
            {
                slot.band = Some(band_index);
                slot.copy = copy;
                slot.cancelled = source.cancelled;
                slot.killed = source.killed;
                slot.added_by = source.added_by;
            }
        }
    }
    s.enqueue(Record::Expanded {
        node: n,
        generation,
        copies: expanded_members,
        items: Rc::new(Value::Array(value)),
    });
    for copy in 0..count {
        let Some(entry) = s.bands[band_index]
            .members
            .get(copy)
            .and_then(|member| member.first().copied())
        else {
            s.error(ErrorKind::Expansion, o);
            return;
        };
        s.enqueue(Record::Emitted {
            to: entry,
            token: Token {
                edge: EdgeId::new(u32::MAX.saturating_sub(entry.get())),
                from: FiringId::new(0),
                generation,
                payload: if copy + 1 == count {
                    std::mem::replace(&mut payload, Rc::new(Value::Null))
                } else {
                    Rc::clone(&payload)
                },
            },
        });
    }
}

pub(super) fn permit(s: &mut State, n: NodeId) -> bool {
    let Some(slot) = s.slots.get(n.as_usize()) else {
        return false;
    };
    let Some(index) = slot.band else { return true };
    let copy = slot.copy;
    let Some(band) = s.bands.get_mut(index) else {
        return false;
    };
    if band.active.get(copy).copied().unwrap_or(false) {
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

fn copy_settled(s: &State, band_index: usize, copy: usize) -> bool {
    let Some(band) = s.bands.get(band_index) else {
        return false;
    };
    let Some(member) = band.members.get(copy) else {
        return false;
    };
    if member.iter().any(|node| {
        s.slots
            .get(node.as_usize())
            .is_some_and(|slot| slot.open != 0)
            || super::splice::holds(s, *node)
    }) {
        return false;
    }
    if member.iter().any(|node| {
        let Some(slot) = s.slots.get(node.as_usize()) else {
            return false;
        };
        slot.pending.values().any(|tokens| !tokens.is_empty())
            && s.parked.iter().any(|(parked, _)| {
                s.slots.get(parked.as_usize()).is_some_and(|parked_slot| {
                    parked_slot.band == Some(band_index) && parked_slot.copy == copy
                })
            })
    }) {
        return false;
    }
    s.bands.iter().enumerate().all(|(index, nested)| {
        index == band_index || nested.active_count == 0 || !member.contains(&nested.parent)
    })
}

pub(super) fn promote(s: &mut State, o: &mut Out) -> bool {
    let mut released = false;
    for index in 0..s.bands.len() {
        if s.bands[index].active_count == 0 {
            continue;
        }
        let copies = s.bands[index].members.len();
        for copy in 0..copies {
            if !s.bands[index].active.get(copy).copied().unwrap_or(false) {
                continue;
            }
            if copy_settled(s, index, copy) {
                if let Some(active) = s.bands[index].active.get_mut(copy) {
                    *active = false;
                    s.bands[index].active_count = s.bands[index].active_count.saturating_sub(1);
                    released = true;
                }
                if let Some(closed) = s.bands[index].closed.get_mut(copy) {
                    *closed = true;
                }
            }
        }
    }
    let mut resumed = false;
    if released {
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
    }
    released || resumed
}

pub(super) fn failed(s: &mut State, n: NodeId, _o: &mut Out) {
    let Some(slot) = s.slots.get(n.as_usize()) else {
        return;
    };
    let Some(mut index) = slot.band else { return };
    loop {
        let Some(band) = s.bands.get_mut(index) else {
            break;
        };
        let parent = band.parent;
        let trigger = band.fail_fast && !band.failed;
        band.failed = true;
        if trigger {
            s.enqueue(Record::FailFast(parent));
        }
        let Some(parent_index) = s.slots.get(parent.as_usize()).and_then(|slot| slot.band) else {
            break;
        };
        if parent_index == index {
            break;
        };
        index = parent_index;
    }
}
