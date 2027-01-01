use super::*;
use crate::splice::Splice;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Barrier {
    pub(super) owner: FiringId,
    pub(super) entries: Vec<NodeId>,
    pub(super) deferred: Vec<Record>,
}

fn withdrawals(s: &State, producer: NodeId, mode: Permission, growth: &mut Growth) {
    if mode == Permission::Append {
        return;
    }
    let mut retire: Vec<bool> = s
        .slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let id = NodeId::new(i as u32);
            id != producer
                && Some(id) != s.live.graph().finish
                && s.live.active(id)
                && slot.last_final.is_none()
                && match mode {
                    Permission::ReplacePending => {
                        slot.added_by.is_some() || slot.open != 0 || !slot.pending.is_empty()
                    }
                    Permission::ReplaceOwn => slot
                        .added_by
                        .and_then(|owner| s.firing(owner))
                        .is_some_and(|f| f.node == producer),
                    Permission::ReplaceAll => true,
                    Permission::Deny | Permission::Append => false,
                }
        })
        .collect();
    if mode != Permission::ReplaceAll {
        for firing in &s.firings {
            if firing.stage != Stage::Admitting || firing.attempt != 1 {
                if let Some(flag) = retire.get_mut(firing.node.as_usize()) {
                    *flag = false;
                }
            }
        }
    }
    for (index, pending) in retire.iter().enumerate() {
        if *pending {
            growth.withdraw_nodes.push(NodeId::new(index as u32));
        }
    }
    for edge in &s.live.graph().edges {
        if s.live.edge_active(edge.id)
            && (retire.get(edge.from.as_usize()) == Some(&true)
                || retire.get(edge.to.as_usize()) == Some(&true))
        {
            growth.withdraw_edges.push(edge.id);
        }
    }
}

pub(super) fn install(
    s: &mut State,
    owner: FiringId,
    request: Splice,
    o: &mut Out,
) -> Result<(), ()> {
    let firing = s.firing(owner).ok_or(())?;
    let producer = firing.node;
    let cancelled = firing.cancelled;
    let mode = request.mode;
    let (mut growth, entries) = crate::splice::plan(&s.live, producer, cancelled, request)?;
    withdrawals(s, producer, mode, &mut growth);
    let replacing = !growth.withdraw_nodes.is_empty();
    let old = s
        .live
        .grow_reversible(growth, entries.to_owned())
        .map_err(|_| ())?;
    let first = old.graph().nodes.len();
    s.remember_growth(old);
    s.resize();
    if replacing {
        for i in 0..s.firings.len() {
            let (id, stage, node) = {
                let item = &s.firings[i];
                (item.id, item.stage, item.node)
            };
            if s.live.active(node) {
                continue;
            }
            if mode == Permission::ReplaceAll {
                if let Some(firing) = s.firing_mut(id) {
                    firing.killed = true;
                    firing.cancelled = true;
                }
                if stage == Stage::Running {
                    o.commands.push(Command::Control {
                        firing: id,
                        control: Control::Kill,
                    });
                } else {
                    state::close(s, id);
                }
            } else if stage == Stage::Admitting {
                state::close(s, id);
            }
        }
        s.parked.retain(|(node, _)| s.live.active(*node));
        for (i, slot) in s.slots.iter_mut().enumerate().take(first) {
            if !s.live.active(NodeId::new(i as u32)) {
                slot.pending.clear();
                if mode == Permission::ReplaceAll {
                    slot.killed = true;
                }
            } else {
                slot.pending.retain(|_, tokens| {
                    tokens.retain(|token| token.from.get() == 0 || s.live.edge_active(token.edge));
                    !tokens.is_empty()
                });
            }
        }
    }
    for slot in s.slots.iter_mut().skip(first) {
        slot.added_by = Some(owner);
        slot.cancelled = cancelled;
    }
    if !entries.is_empty() {
        s.additions.push(Barrier {
            owner,
            entries,
            deferred: Vec::new(),
        });
    }
    Ok(())
}

pub(super) fn emit(s: &mut State, owner: FiringId, emission: Record) {
    if let Some(barrier) = s.additions.iter_mut().find(|b| b.owner == owner) {
        barrier.deferred.push(emission);
    } else {
        s.enqueue(emission);
    }
}

pub(super) fn seed(s: &mut State, owner: FiringId) {
    let Some(barrier) = s.additions.iter_mut().find(|b| b.owner == owner) else {
        return;
    };
    let entries = std::mem::take(&mut barrier.entries);
    let Some(firing) = s.firing(owner) else {
        return;
    };
    let Some(outcome) = &firing.outcome else {
        return;
    };
    let generation = firing.generation;
    let output = Rc::clone(&outcome.output);
    for to in entries {
        if s.live.active(to) {
            s.enqueue(Record::Emitted {
                to,
                token: Token {
                    edge: EdgeId::new(u32::MAX.saturating_sub(to.get())),
                    from: FiringId::new(0),
                    generation,
                    payload: Rc::clone(&output),
                },
            });
        }
    }
}

pub(super) fn holds(s: &State, node: NodeId) -> bool {
    s.additions
        .iter()
        .any(|b| s.firing(b.owner).is_some_and(|f| f.node == node))
}

fn ready(s: &State, barrier: &Barrier) -> bool {
    let owned = |node: NodeId| {
        s.slots.get(node.as_usize()).and_then(|slot| slot.added_by) == Some(barrier.owner)
    };
    !s.slots
        .iter()
        .any(|slot| slot.added_by == Some(barrier.owner) && slot.open > 0)
        && !s.parked.iter().any(|(node, _)| owned(*node))
        && !s
            .additions
            .iter()
            .any(|other| s.firing(other.owner).is_some_and(|f| owned(f.node)))
}

pub(super) fn release(s: &mut State) -> bool {
    let Some(index) = s.additions.iter().position(|b| {
        s.firing(b.owner)
            .is_none_or(|f| f.stage == Stage::Done && (!b.entries.is_empty() || ready(s, b)))
    }) else {
        return false;
    };
    let barrier = s.additions.remove(index);
    if barrier.entries.is_empty()
        && s.restart.is_none()
        && s.firing(barrier.owner).is_some_and(|f| {
            !f.killed
                && !s
                    .slots
                    .get(f.node.as_usize())
                    .is_some_and(|slot| slot.killed)
        })
    {
        for record in barrier.deferred {
            if let Record::Emitted { token, .. } = &record {
                if !s.live.edge_active(token.edge) {
                    continue;
                }
            }
            s.enqueue(record);
        }
    }
    true
}
