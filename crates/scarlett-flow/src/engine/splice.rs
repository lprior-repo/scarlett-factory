use super::state::Slot;
use super::*;
use crate::splice::Splice;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Barrier {
    pub(super) owner: FiringId,
    pub(super) entries: Vec<NodeId>,
    pub(super) deferred: Vec<Record>,
}

fn node_id_from_index(index: usize) -> NodeId {
    let Ok(raw) = u32::try_from(index) else {
        return NodeId::new(0);
    };
    NodeId::new(raw)
}

fn retire_own(s: &State, producer: NodeId, slot: &Slot) -> bool {
    slot.added_by
        .and_then(|owner| s.firing(owner))
        .is_some_and(|f| f.node == producer)
}

fn retire_pending(slot: &Slot) -> bool {
    slot.added_by.is_some() || slot.open != 0 || !slot.pending.is_empty()
}

fn should_retire(s: &State, producer: NodeId, mode: Permission, id: NodeId, slot: &Slot) -> bool {
    id != producer
        && Some(id) != s.live.graph().finish
        && s.live.active(id)
        && slot.last_final.is_none()
        && match mode {
            Permission::ReplacePending => retire_pending(slot),
            Permission::ReplaceOwn => retire_own(s, producer, slot),
            Permission::ReplaceAll => true,
            Permission::Deny | Permission::Append => false,
        }
}

fn retirement_flags(s: &State, producer: NodeId, mode: Permission) -> Vec<bool> {
    s.slots.iter().enumerate()
        .map(|(index, slot)| should_retire(s, producer, mode, node_id_from_index(index), slot))
        .collect()
}

fn keep_firing_retirements(s: &State, retire: &mut [bool]) {
    if s.firings
        .iter()
        .any(|firing| firing.stage != Stage::Admitting || firing.attempt != 1)
    {
        for firing in s.firings.iter() {
            if firing.stage != Stage::Admitting || firing.attempt != 1 {
                if let Some(flag) = retire.get_mut(firing.node.as_usize()) {
                    *flag = false;
                }
            }
        }
    }
}

fn withdrawn_edges(s: &State, retire: &[bool], growth: &mut Growth) {
    for edge in s.live.graph().edges.iter() {
        if s.live.edge_active(edge.id)
            && (retire.get(edge.from.as_usize()) == Some(&true)
                || retire.get(edge.to.as_usize()) == Some(&true))
        {
            growth.withdraw_edges.push(edge.id);
        }
    }
}

fn withdrawals(s: &State, producer: NodeId, mode: Permission, growth: &mut Growth) {
    if mode == Permission::Append {
        return;
    }
    let mut retire = retirement_flags(s, producer, mode);
    if mode != Permission::ReplaceAll {
        keep_firing_retirements(s, &mut retire);
    }
    for (index, pending) in retire.iter().enumerate() {
        if *pending {
            growth.withdraw_nodes.push(node_id_from_index(index));
        }
    }
    withdrawn_edges(s, &retire, growth);
}

pub(super) fn install(
    s: &mut State,
    owner: FiringId,
    request: Splice,
    o: &mut Out,
) -> Result<(), ()> {
    let producer = s.firing(owner).ok_or(())?.node;
    let cancelled = s.firing(owner).is_some_and(|firing| firing.cancelled);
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
        close_replaced(s, o, mode, first);
    }
    mark_new_slots(s, owner, cancelled, first);
    if replacing && fan::empty_fan_rules(s) {
        super::tokens::recheck_pending(s, o);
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

fn kill_replaced_firing(s: &mut State, o: &mut Out, id: FiringId, stage: Stage) {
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
}

fn close_replaced_firings(s: &mut State, o: &mut Out, mode: Permission) {
    let firing_count = s.firings.len();
    for index in 0..firing_count {
        let Some(firing) = s.firings.get(index) else {
            return;
        };
        let id = firing.id;
        let stage = firing.stage;
        let node = firing.node;
        if !s.live.active(node) {
            if mode == Permission::ReplaceAll {
                kill_replaced_firing(s, o, id, stage);
            } else if stage == Stage::Admitting {
                state::close(s, id);
            }
        }
    }
}

fn close_replaced(s: &mut State, o: &mut Out, mode: Permission, first: usize) {
    close_replaced_firings(s, o, mode);
    s.parked.retain(|(node, _)| s.live.active(*node));
    for slot_index in 0..first {
        let Some(slot) = s.slots.get_mut(slot_index) else {
            return;
        };
        if !s.live.active(node_id_from_index(slot_index)) {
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

fn mark_new_slots(s: &mut State, owner: FiringId, cancelled: bool, first: usize) {
    let mut index = first;
    while index < s.slots.len() {
        let Some(slot) = s.slots.get_mut(index) else {
            return;
        };
        slot.added_by = Some(owner);
        slot.cancelled = cancelled;
        index = index.saturating_add(1);
    }
}

pub(super) fn emit(s: &mut State, owner: FiringId, emission: Record) {
    let Some(barrier) = s.additions.iter_mut().find(|b| b.owner == owner) else {
        s.enqueue(emission);
        return;
    };
    barrier.deferred.push(emission);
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
    for index in 0..entries.len() {
        let Some(to) = entries.get(index) else {
            return;
        };
        if s.live.active(*to) {
            s.enqueue(Record::Emitted {
                to: *to,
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
    for barrier in s.additions.iter() {
        if let Some(firing) = s.firing(barrier.owner) {
            if firing.node == node {
                return true;
            }
        }
    }
    false
}

fn owned_by(s: &State, barrier: &Barrier, node: NodeId) -> bool {
    s.slots.get(node.as_usize()).and_then(|slot| slot.added_by) == Some(barrier.owner)
}

fn open_owned_slots(s: &State, barrier: &Barrier) -> bool {
    s.slots
        .iter()
        .any(|slot| slot.added_by == Some(barrier.owner) && slot.open > 0)
}

fn parked_owned(s: &State, barrier: &Barrier) -> bool {
    s.parked.iter().any(|(node, _)| owned_by(s, barrier, *node))
}

fn other_owned(s: &State, barrier: &Barrier) -> bool {
    s.additions.iter().any(|other| {
        s.firing(other.owner)
            .is_some_and(|firing| owned_by(s, barrier, firing.node))
    })
}

fn ready(s: &State, barrier: &Barrier) -> bool {
    !open_owned_slots(s, barrier) && !parked_owned(s, barrier) && !other_owned(s, barrier)
}

pub(super) fn release(s: &mut State) -> bool {
    let mut index = 0usize;
    let mut found = false;
    while index < s.additions.len() {
        let Some(barrier) = s.additions.get(index) else {
            return false;
        };
        if s.firing(barrier.owner).is_none_or(|f| {
            f.stage == Stage::Done && (!barrier.entries.is_empty() || ready(s, barrier))
        }) {
            found = true;
            break;
        }
        index = index.saturating_add(1);
    }
    if !found {
        return false;
    }
    let mut barrier = s.additions.remove(index);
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
        let deferred_count = barrier.deferred.len();
        let mut processed = 0usize;
        while processed < deferred_count {
            let record = barrier.deferred.remove(0);
            if let Record::Emitted { token, .. } = &record {
                if !s.live.edge_active(token.edge) {
                    processed = processed.saturating_add(1);
                    continue;
                }
            }
            s.enqueue(record);
            processed = processed.saturating_add(1);
        }
    }
    true
}
