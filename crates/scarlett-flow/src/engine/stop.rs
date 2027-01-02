use super::*;

fn assert_scope_preconditions(s: &State) {
    if s.root_kill {
        assert!(s.root_cancel);
    }
    assert!(s.slots.iter().all(|slot| match slot.killed {
        true => slot.cancelled,
        false => true,
    }));
}

fn assert_scope_postconditions(s: &State, target: &Target, kill: bool) {
    if s.root_kill {
        assert!(s.root_cancel);
    }
    assert!(s.slots.iter().all(|slot| match slot.killed {
        true => slot.cancelled,
        false => true,
    }));
    if matches!(target, Target::Root) {
        if !s.root_cancel {
            assert!(s.root_kill);
        }
        assert!(s.slots.iter().all(|slot| slot.cancelled));
        if kill {
            assert!(s.slots.iter().all(|slot| slot.killed));
        }
    }
}

fn never_ran_indices(s: &State) -> Vec<NodeId> {
    let mut never_ran = Vec::new();
    for index in 0..s.slots.len() {
        let Some(slot) = s.slots.get(index) else {
            continue;
        };
        if slot.fired.is_empty() {
            match u32::try_from(index) {
                Ok(raw) => never_ran.push(NodeId::new(raw)),
                Err(_) => {}
            }
        }
    }
    never_ran
}

fn scope_membership(s: &State, target: &Target) -> Vec<bool> {
    let slot_count = s.slots.len();
    let (root, group) = match target {
        Target::Fan(root) => (Some(*root), None),
        Target::Group(name) => (None, Some(name.as_str())),
        Target::Root => return Vec::new(),
    };
    let mut membership = vec![false; slot_count];
    for index in 0..slot_count {
        let mut member = false;
        if root.is_some_and(|node| node.as_usize() == index) {
            member = true;
        }
        if group.is_some_and(|name| {
            s.live()
                .graph()
                .nodes
                .get(index)
                .and_then(|node| node.cancel_group.as_deref())
                == Some(name)
        }) {
            member = true;
        }
        if let Some(value) = membership.get_mut(index) {
            *value = member;
        }
    }
    for index in 0..slot_count {
        let band = s
            .slots
            .get(index)
            .and_then(|slot| slot.band)
            .and_then(|id| s.bands.get(id))
            .map(|band| band.parent);
        let producer = s
            .slots
            .get(index)
            .and_then(|slot| slot.added_by)
            .and_then(|id| s.firing(id))
            .map(|firing| firing.node);
        let mut member = membership.get(index).is_some_and(|flag| *flag);
        if band.is_some_and(|node| membership.get(node.as_usize()).is_some_and(|flag| *flag)) {
            member = true;
        }
        if producer.is_some_and(|node| membership.get(node.as_usize()).is_some_and(|flag| *flag)) {
            member = true;
        }
        if let Some(value) = membership.get_mut(index) {
            *value = member;
        }
    }
    membership
}

fn cancel_root_admitting(s: &mut State, kill: bool, o: &mut Out) -> bool {
    for index in 0..s.slots.len() {
        if let Some(slot) = s.slots.get_mut(index) {
            slot.cancelled = true;
            if kill {
                slot.killed = true;
                slot.pending.clear();
            }
        }
    }
    if !kill {
        s.status = RunStatus::Cancelled;
        return true;
    }
    s.phase = Phase::Finished;
    s.status = RunStatus::Cancelled;
    o.commands.push(Command::Finish {
        status: RunStatus::Cancelled,
        restart: None,
        never_ran: never_ran_indices(s),
    });
    true
}

fn cancel_root_new(s: &mut State, o: &mut Out) {
    s.phase = Phase::Finished;
    s.status = RunStatus::Cancelled;
    o.commands.push(Command::Finish {
        status: RunStatus::Cancelled,
        restart: None,
        never_ran: never_ran_indices(s),
    });
}

fn cancel_slots(s: &mut State, membership: Option<&Vec<bool>>, kill: bool) {
    assert!(
        membership
            .as_ref()
            .is_none_or(|values| values.len() == s.slots.len())
    );
    for index in 0..s.slots.len() {
        if let Some(values) = membership {
            if !values.get(index).is_some_and(|flag| *flag) {
                continue;
            }
        }
        if let Some(slot) = s.slots.get_mut(index) {
            slot.cancelled = true;
            if kill {
                slot.killed = true;
                slot.pending.clear();
            }
        }
    }
}

struct FiringSnapshot {
    id: FiringId,
    index: NodeId,
    stage: Stage,
    attempt: u32,
    was_killed: bool,
    was_cancelled: bool,
}

fn kill_firing(s: &mut State, snapshot: &FiringSnapshot, o: &mut Out) {
    let root_kill = s.root_kill;
    if let Some(firing) = s.firing_mut(snapshot.id) {
        firing.killed = true;
        firing.cancelled = true;
        if snapshot.stage == Stage::Waiting {
            firing.late_timer = if root_kill {
                None
            } else {
                Some(snapshot.attempt)
            };
        }
    }
    if snapshot.stage == Stage::Running {
        o.commands.push(Command::Control {
            firing: snapshot.id,
            control: Control::Kill,
        });
    } else if snapshot.stage == Stage::Waiting {
        if !root_kill {
            o.commands.push(Command::Control {
                firing: snapshot.id,
                control: Control::Kill,
            });
        }
        work::complete(
            s,
            snapshot.id,
            Outcome::new(Status::Cancelled, Value::Null),
            o,
        );
        if let Some(firing) = s.firing_mut(snapshot.id) {
            firing.late_timer = if root_kill {
                None
            } else {
                Some(snapshot.attempt)
            };
        }
    } else {
        state::close(s, snapshot.id);
    }
}

fn cancel_firing(s: &mut State, snapshot: &FiringSnapshot, o: &mut Out) {
    let run_on_cancel = s
        .live()
        .graph()
        .nodes
        .get(snapshot.index.as_usize())
        .is_some_and(|node| node.run_on_cancel);
    if let Some(firing) = s.firing_mut(snapshot.id) {
        firing.cancelled = true;
        if snapshot.stage == Stage::Waiting {
            firing.late_timer = Some(snapshot.attempt);
        }
    }
    match snapshot.stage {
        Stage::Running => {
            if !snapshot.was_cancelled && !snapshot.was_killed {
                o.commands.push(Command::Control {
                    firing: snapshot.id,
                    control: Control::Cancel,
                });
            }
        }
        Stage::Waiting => {
            work::complete(
                s,
                snapshot.id,
                Outcome::new(Status::Cancelled, Value::Null),
                o,
            );
            if let Some(firing) = s.firing_mut(snapshot.id) {
                firing.late_timer = Some(snapshot.attempt);
            }
        }
        Stage::Admitting => {
            if !run_on_cancel {
                work::complete(
                    s,
                    snapshot.id,
                    Outcome::new(Status::Cancelled, Value::Null),
                    o,
                )
            }
        }
        Stage::Routing => {}
        Stage::Done => {}
    }
}

fn cancel_firings(s: &mut State, membership: Option<&Vec<bool>>, kill: bool, o: &mut Out) {
    assert!(
        membership
            .as_ref()
            .is_none_or(|values| values.len() == s.slots.len())
    );
    let initial_firings = s.firings.len();
    for firing_index in 0..initial_firings {
        let Some(id) = s.firings.get(firing_index).map(|firing| firing.id) else {
            continue;
        };
        let Some(snapshot) = s.firing(id).map(|firing| FiringSnapshot {
            id: firing.id,
            index: firing.node,
            stage: firing.stage,
            attempt: firing.attempt,
            was_killed: firing.killed,
            was_cancelled: firing.cancelled,
        }) else {
            continue;
        };
        if snapshot.stage == Stage::Done {
            continue;
        }
        if let Some(values) = membership {
            if !values
                .get(snapshot.index.as_usize())
                .is_some_and(|flag| *flag)
            {
                continue;
            }
        }
        if kill {
            kill_firing(s, &snapshot, o);
        } else {
            cancel_firing(s, &snapshot, o);
        }
    }
}

fn resume_parked(s: &mut State, o: &mut Out) {
    let initial_parked = s.parked.len();
    for _ in 0..initial_parked {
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
            .is_some_and(|node| node.run_on_cancel);
        if cancelled && !run_on_cancel {
            tokens::resume(s, node, generation, o);
        } else {
            s.parked.push_back((node, generation));
        }
    }
}

pub(super) fn checkpoint_failed(s: &mut State, o: &mut Out) {
    s.error(ErrorKind::WorkspaceCheckpoint, o);
    s.restart = None;
    s.parked.clear();
    cancel_slots(s, None, true);
    cancel_firings(s, None, true, o);
}

pub(super) fn scope(s: &mut State, target: Target, kill: bool, o: &mut Out) {
    assert_scope_preconditions(s);
    if matches!(target, Target::Root) {
        s.root_cancel = true;
        if kill {
            s.root_kill = true;
        }
        if s.phase == Phase::Admitting && s.firings.is_empty() {
            if cancel_root_admitting(s, kill, o) {
                return;
            }
        }
        if s.phase == Phase::New && s.firings.is_empty() {
            cancel_root_new(s, o);
            return;
        }
    }
    let membership = match target {
        Target::Root => None,
        Target::Fan(_) | Target::Group(_) => Some(scope_membership(s, &target)),
    };
    cancel_slots(s, membership.as_ref(), kill);
    if kill {
        let slots = &s.slots;
        s.parked
            .retain(|(node, _)| !slots.get(node.as_usize()).is_some_and(|slot| slot.killed));
    }
    cancel_firings(s, membership.as_ref(), kill, o);
    assert_scope_postconditions(s, &target, kill);
    if !kill {
        resume_parked(s, o);
    }
}

pub(super) fn deliver(s: &mut State, id: FiringId, value: Value, o: &mut Out) {
    let Some(firing) = s.firing(id) else {
        return;
    };
    if firing.stage != Stage::Running || firing.cancelled || firing.killed {
        return;
    }
    assert!(firing.stage == Stage::Running);
    assert!(!firing.cancelled);
    assert!(!firing.killed);
    o.commands.push(Command::Control {
        firing: id,
        control: Control::Deliver(value),
    });
}

fn assert_restart_preconditions(s: &State, target: NodeId) {
    assert!(s.slots.get(target.as_usize()).is_some());
    assert!(!s.slots.is_empty());
}

fn restart_slots(s: &mut State) {
    assert!(!s.slots.is_empty());
    for index in 0..s.slots.len() {
        if let Some(slot) = s.slots.get_mut(index) {
            slot.pending.clear();
            slot.cancelled = true;
            super::restart::reset_fired_fence(slot);
        }
    }
}

fn restart_firings(s: &mut State, o: &mut Out) {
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
        match stage {
            Stage::Running => {
                if let Some(firing) = s.firing_mut(id) {
                    firing.cancelled = true;
                }
                if !already_cancelled {
                    o.commands.push(Command::Control {
                        firing: id,
                        control: Control::Cancel,
                    });
                }
            }
            Stage::Waiting => {
                if let Some(firing) = s.firing_mut(id) {
                    firing.cancelled = true;
                    firing.killed = true;
                    firing.late_timer = Some(attempt);
                }
                state::close(s, id);
            }
            Stage::Admitting => {
                if let Some(firing) = s.firing_mut(id) {
                    firing.cancelled = true;
                    firing.killed = true;
                }
                state::close(s, id);
            }
            Stage::Routing => {
                if let Some(firing) = s.firing_mut(id) {
                    firing.cancelled = true;
                    firing.killed = true;
                }
                state::close(s, id);
            }
            Stage::Done => {}
        }
    }
}

pub(super) fn restart(s: &mut State, target: NodeId, o: &mut Out) {
    assert_restart_preconditions(s, target);
    s.restart = Some(target);
    s.additions.clear();
    s.parked.clear();
    restart_slots(s);
    restart_firings(s, o);
}
