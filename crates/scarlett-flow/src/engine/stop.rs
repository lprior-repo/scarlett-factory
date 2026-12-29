use super::*;

fn scope_membership(s: &State, target: &Target) -> Vec<bool> {
    let (root, group) = match target {
        Target::Fan(root) => (Some(*root), None),
        Target::Group(name) => (None, Some(name.as_str())),
        Target::Root => return Vec::new(),
    };
    let mut membership = vec![false; s.slots.len()];
    for index in 0..s.slots.len() {
        membership[index] = root.is_some_and(|node| node.as_usize() == index)
            || group.is_some_and(|name| {
                s.live()
                    .graph()
                    .nodes
                    .get(index)
                    .and_then(|value| value.cancel_group.as_deref())
                    == Some(name)
            });
    }
    for _ in 0..s.slots.len() {
        let mut changed = false;
        for index in 0..s.slots.len() {
            let Some(band) = s.slots.get(index).and_then(|slot| slot.band) else {
                continue;
            };
            let Some(parent) = s.bands.get(band).map(|value| value.parent) else {
                continue;
            };
            if membership[parent.as_usize()] && !membership[index] {
                membership[index] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    membership
}

pub(super) fn scope(s: &mut State, target: Target, kill: bool, o: &mut Out) {
    if matches!(target, Target::Root) {
        s.root_cancel = true;
        if kill {
            s.root_kill = true;
        }
        if s.phase == Phase::Admitting && s.firings.is_empty() {
            for slot in &mut s.slots {
                slot.cancelled = true;
                if kill {
                    slot.killed = true;
                    slot.pending.clear();
                }
            }
            if !kill {
                s.status = RunStatus::Cancelled;
                return;
            }
            s.phase = Phase::Finished;
            s.status = RunStatus::Cancelled;
            o.commands.push(Command::Finish {
                status: RunStatus::Cancelled,
                restart: None,
                never_ran: s
                    .slots
                    .iter()
                    .enumerate()
                    .filter_map(|(index, slot)| slot.fired.is_empty().then_some(index))
                    .filter_map(|index| u32::try_from(index).ok().map(NodeId::new))
                    .collect(),
            });
            return;
        }
        if s.phase == Phase::New && s.firings.is_empty() {
            s.phase = Phase::Finished;
            s.status = RunStatus::Cancelled;
            o.commands.push(Command::Finish {
                status: RunStatus::Cancelled,
                restart: None,
                never_ran: s
                    .slots
                    .iter()
                    .enumerate()
                    .filter_map(|(index, slot)| slot.fired.is_empty().then_some(index))
                    .filter_map(|index| u32::try_from(index).ok().map(NodeId::new))
                    .collect(),
            });
            return;
        }
    }
    let membership = match target {
        Target::Root => None,
        _ => Some(scope_membership(s, &target)),
    };
    for index in 0..s.slots.len() {
        if membership
            .as_ref()
            .is_some_and(|values| !values.get(index).copied().unwrap_or(false))
        {
            continue;
        }
        if let Some(slot) = s.slots.get_mut(index) {
            slot.cancelled = true;
            if kill {
                slot.killed = true;
                slot.pending.clear();
            }
        }
    }
    if kill {
        let slots = &s.slots;
        s.parked
            .retain(|(node, _)| !slots.get(node.as_usize()).is_some_and(|slot| slot.killed));
    }
    let initial_firings = s.firings.len();
    for firing_index in 0..initial_firings {
        let Some(id) = s.firings.get(firing_index).map(|firing| firing.id) else {
            continue;
        };
        let Some((index, stage, attempt, was_killed, was_cancelled)) = s.firing(id).map(|firing| {
            (
                firing.node,
                firing.stage,
                firing.attempt,
                firing.killed,
                firing.cancelled,
            )
        }) else {
            continue;
        };
        if stage == Stage::Done
            || membership
                .as_ref()
                .is_some_and(|values| !values.get(index.as_usize()).copied().unwrap_or(false))
        {
            continue;
        }
        if kill {
            let root_kill = s.root_kill;
            if stage == Stage::Admitting {
                if let Some(scope) = s
                    .live
                    .graph()
                    .nodes
                    .get(index.as_usize())
                    .map(|node| node.scope)
                {
                    if let Some(demand) = s.scope_demand.get_mut(scope.as_usize()) {
                        *demand = demand.saturating_sub(1);
                    }
                }
            }
            if let Some(firing) = s.firing_mut(id) {
                firing.killed = true;
                firing.cancelled = true;
                if stage == Stage::Waiting {
                    firing.late_timer = if root_kill { None } else { Some(attempt) };
                }
            }
            if stage == Stage::Running {
                o.commands.push(Command::Control {
                    firing: id,
                    control: Control::Kill,
                });
            } else if stage == Stage::Waiting {
                if !root_kill {
                    o.commands.push(Command::Control {
                        firing: id,
                        control: Control::Kill,
                    });
                }
                work::complete(s, id, Outcome::new(Status::Cancelled, Value::Null), o);
                if let Some(firing) = s.firing_mut(id) {
                    firing.late_timer = if root_kill { None } else { Some(attempt) };
                }
            } else if stage != Stage::Running && stage != Stage::Admitting {
                state::close(s, id);
            }
            continue;
        }
        let run_on_cancel = s
            .live()
            .graph()
            .nodes
            .get(index.as_usize())
            .map(|node| node.run_on_cancel)
            .unwrap_or(false);
        if let Some(firing) = s.firing_mut(id) {
            firing.cancelled = true;
            if stage == Stage::Waiting {
                firing.late_timer = Some(attempt);
            }
        }
        match stage {
            Stage::Running if !was_cancelled && !was_killed => o.commands.push(Command::Control {
                firing: id,
                control: Control::Cancel,
            }),
            Stage::Waiting => {
                work::complete(s, id, Outcome::new(Status::Cancelled, Value::Null), o);
                if let Some(firing) = s.firing_mut(id) {
                    firing.late_timer = Some(attempt);
                }
            }
            Stage::Admitting if !run_on_cancel => {
                work::complete(s, id, Outcome::new(Status::Cancelled, Value::Null), o)
            }
            _ => {}
        }
    }
    if !kill {
        let parked = s.parked.len();
        for _ in 0..parked {
            let Some((node, generation)) = s.parked.pop_front() else {
                break;
            };
            let cancelled = s
                .slots
                .get(node.as_usize())
                .is_some_and(|slot| slot.cancelled);
            let run_on_cancel = s
                .live()
                .graph()
                .nodes
                .get(node.as_usize())
                .is_some_and(|value| value.run_on_cancel);
            if cancelled && !run_on_cancel {
                tokens::resume(s, node, generation, o);
            } else {
                s.parked.push_back((node, generation));
            }
        }
    }
}

pub(super) fn deliver(s: &mut State, id: FiringId, value: Value, o: &mut Out) {
    let Some(firing) = s.firing(id) else {
        return;
    };
    if firing.stage != Stage::Running || firing.cancelled || firing.killed {
        return;
    }
    o.commands.push(Command::Control {
        firing: id,
        control: Control::Deliver(value),
    });
}

pub(super) fn restart(s: &mut State, target: NodeId, o: &mut Out) {
    s.restart = Some(target);
    s.parked.clear();
    for slot in &mut s.slots {
        slot.pending.clear();
        slot.cancelled = true;
    }
    let initial_firings = s.firings.len();
    for firing_index in 0..initial_firings {
        let Some(id) = s.firings.get(firing_index).map(|firing| firing.id) else {
            continue;
        };
        let Some((stage, attempt, already_cancelled)) = s
            .firing(id)
            .map(|firing| (firing.stage, firing.attempt, firing.cancelled))
        else {
            continue;
        };
        if stage == Stage::Running {
            if let Some(firing) = s.firing_mut(id) {
                firing.cancelled = true;
            }
            if !already_cancelled {
                o.commands.push(Command::Control {
                    firing: id,
                    control: Control::Cancel,
                });
            }
        } else if stage == Stage::Waiting {
            if let Some(firing) = s.firing_mut(id) {
                firing.cancelled = true;
                firing.killed = true;
                firing.late_timer = Some(attempt);
            }
            state::close(s, id);
        } else {
            if let Some(firing) = s.firing_mut(id) {
                firing.cancelled = true;
                firing.killed = true;
            }
            state::close(s, id);
        }
    }
}
