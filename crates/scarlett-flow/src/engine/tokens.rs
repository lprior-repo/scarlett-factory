use super::*;

fn needed(s: &State, n: NodeId) -> u32 {
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        return 0;
    };
    match node.join {
        Join::All => s
            .slots
            .get(n.as_usize())
            .map_or(0, |slot| slot.incoming as u32),
        Join::Any => 1,
        Join::Quorum(value) => value,
    }
}

fn cancelled_source(s: &State, token: &Token) -> bool {
    if token.from.get() == 0 {
        return false;
    }
    let Some(firing) = s.firing(token.from) else {
        return false;
    };
    firing.cancelled
        || s.slots
            .get(firing.node.as_usize())
            .is_some_and(|slot| slot.cancelled)
}

fn synthetic_cancel_ready(s: &State, n: NodeId, inputs: &[Token]) -> bool {
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        return false;
    };
    let cancelled = s.slots.get(n.as_usize()).is_some_and(|slot| slot.cancelled)
        || inputs.iter().any(|token| cancelled_source(s, token));
    cancelled && (!node.run_on_cancel || node.fanout.is_some())
}

fn synthetic(status: Status, output: Value) -> Outcome {
    Outcome::new(status, output)
}

fn complete_without_work(
    s: &mut State,
    n: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    cancelled: bool,
    outcome: Outcome,
    o: &mut Out,
) {
    let Ok(id_value) = u32::try_from(s.firings.len().saturating_add(1)) else {
        s.error(ErrorKind::Limit, o);
        return;
    };
    let id = FiringId::new(id_value);
    if s.live.graph().nodes.get(n.as_usize()).is_none() {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    }
    s.firings.push(Firing {
        id,
        node: n,
        generation,
        attempt: 1,
        inputs,
        config: Rc::new(Value::Null),
        stage: Stage::Admitting,
        cancelled,
        killed: false,
        started: false,
        late_timer: None,
        outcome: None,
        groups: Vec::new(),
    });
    state::opened(s, n);
    work::complete(s, id, outcome, o);
}

fn process_inputs(
    s: &mut State,
    n: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    forced: bool,
    o: &mut Out,
) {
    let (count, cancelled_slot) = {
        let Some(slot) = s.slots.get_mut(n.as_usize()) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        if slot.killed || slot.fired.contains(&generation) {
            return;
        }
        slot.fired.insert(generation);
        (slot.count, slot.cancelled)
    };
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let mut inputs = inputs;
    if inputs.len() > 1 {
        inputs.sort_by_key(|item| item.edge);
    }
    let cancelled = cancelled_slot || inputs.iter().any(|item| cancelled_source(s, item));
    let cancel_completion = cancelled && (!node.run_on_cancel || node.fanout.is_some());
    if !guards::within_budget(count, node.max_firings) {
        if cancel_completion {
            if !forced {
                complete_without_work(
                    s,
                    n,
                    generation,
                    inputs,
                    true,
                    synthetic(Status::Cancelled, Value::Null),
                    o,
                );
            }
        } else {
            s.error(ErrorKind::Budget, o);
        }
        return;
    }
    if let Some(slot) = s.slots.get_mut(n.as_usize()) {
        slot.count = slot.count.saturating_add(1);
    }
    if cancelled && !node.run_on_cancel {
        complete_without_work(
            s,
            n,
            generation,
            inputs,
            true,
            synthetic(Status::Cancelled, Value::Null),
            o,
        );
        return;
    }
    if node.fanout.is_some() {
        if cancelled {
            complete_without_work(
                s,
                n,
                generation,
                inputs,
                true,
                synthetic(Status::Cancelled, Value::Null),
                o,
            );
        } else {
            fan::expand(s, n, generation, inputs, o);
        }
        return;
    }
    let Ok(config) = env::prepare(s, n, generation, &inputs, 1) else {
        complete_without_work(
            s,
            n,
            generation,
            inputs,
            cancelled,
            synthetic(Status::Failure, Value::Null),
            o,
        );
        s.error(ErrorKind::Evaluation, o);
        return;
    };
    let Some(config) = config else {
        let status = if cancelled {
            Status::Cancelled
        } else {
            Status::Skipped
        };
        complete_without_work(
            s,
            n,
            generation,
            inputs,
            cancelled,
            synthetic(status, Value::Null),
            o,
        );
        return;
    };
    let Ok(id_value) = u32::try_from(s.firings.len().saturating_add(1)) else {
        s.error(ErrorKind::Limit, o);
        return;
    };
    let id = FiringId::new(id_value);
    s.firings.push(Firing {
        id,
        node: n,
        generation,
        attempt: 1,
        inputs,
        config: Rc::new(config),
        stage: Stage::Admitting,
        cancelled,
        killed: false,
        started: false,
        late_timer: None,
        outcome: None,
        groups: Vec::new(),
    });
    state::opened(s, n);
    o.commands.push(Command::Admit {
        firing: Some(id),
        attempt: 1,
    });
}

fn process(s: &mut State, n: NodeId, token: Token, o: &mut Out) {
    if !s.live.active(n) {
        return;
    }
    let generation = token.generation;
    let forced = token.from.get() == 0;
    let need = needed(s, n);
    let immediate = {
        let Some(slot) = s.slots.get(n.as_usize()) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        if slot.killed || slot.fired.contains(&generation) {
            return;
        }
        let pending = slot.pending.get(&generation);
        if pending.is_some_and(|items| items.iter().any(|old| old.edge == token.edge)) {
            return;
        }
        pending.is_none_or(Vec::is_empty) && (forced || need <= 1)
    };
    if immediate {
        let bypass_permit = synthetic_cancel_ready(s, n, std::slice::from_ref(&token));
        if !bypass_permit && !fan::permit(s, n) {
            let inputs = s.single_input(token);
            let Some(slot) = s.slots.get_mut(n.as_usize()) else {
                s.error(ErrorKind::UnknownFiring, o);
                return;
            };
            slot.pending.insert(generation, inputs);
            if !s
                .parked
                .iter()
                .any(|(node, generation0)| *node == n && *generation0 == generation)
            {
                s.parked.push_back((n, generation));
            }
            return;
        }
        let inputs = s.single_input(token);
        process_inputs(s, n, generation, inputs, forced, o);
        return;
    }
    let can_fire = {
        let Some(slot) = s.slots.get_mut(n.as_usize()) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        let pending = slot.pending.entry(generation).or_default();
        pending.push(token);
        guards::may_fire(false, forced, pending.len() as u32, need)
    };
    if !can_fire {
        return;
    }
    let bypass_permit = s
        .slots
        .get(n.as_usize())
        .and_then(|slot| slot.pending.get(&generation))
        .is_some_and(|inputs| synthetic_cancel_ready(s, n, inputs));
    if !bypass_permit && !fan::permit(s, n) {
        if !s
            .parked
            .iter()
            .any(|(node, generation0)| *node == n && *generation0 == generation)
        {
            s.parked.push_back((n, generation));
        }
        return;
    }
    let Some(slot) = s.slots.get_mut(n.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let Some(inputs) = slot.pending.remove(&generation) else {
        return;
    };
    if let Some(index) = s
        .parked
        .iter()
        .position(|(node, generation0)| *node == n && *generation0 == generation)
    {
        s.parked.remove(index);
    }
    process_inputs(s, n, generation, inputs, forced, o);
}
pub(super) fn arrive(s: &mut State, n: NodeId, token: Token, o: &mut Out) {
    process(s, n, token, o);
}

pub(super) fn resume(s: &mut State, n: NodeId, generation: u32, o: &mut Out) {
    let inputs = {
        let Some(slot) = s.slots.get_mut(n.as_usize()) else {
            return;
        };
        let Some(inputs) = slot.pending.remove(&generation) else {
            return;
        };
        inputs
    };
    for token in inputs {
        process(s, n, token, o);
    }
}
