use super::*;

fn valid_token(s: &State, n: NodeId, token: &Token) -> bool {
    let graph = s.live.graph();
    let node_known = graph.nodes.get(n.as_usize()).is_some();
    let no_source = token.from.get() == 0;
    let source_edge = !no_source
        && graph
            .edges
            .get(token.edge.as_usize())
            .is_some_and(|edge| edge.to == n);
    let valid = node_known && (no_source || source_edge);
    if valid {
        assert!(node_known);
        assert!(no_source || source_edge);
    } else {
        assert!(!node_known || (!no_source && !source_edge));
    }
    valid
}

fn needed(s: &State, n: NodeId) -> u32 {
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        assert!(s.live.graph().nodes.get(n.as_usize()).is_none());
        return 0;
    };
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    match node.join {
        Join::All => s
            .slots
            .get(n.as_usize())
            .map_or(0, |slot| u32::try_from(slot.incoming).unwrap_or(u32::MAX)),
        Join::Any => 1,
        Join::Quorum(limit) => limit,
    }
}

fn cancelled_source(s: &State, token: &Token) -> bool {
    let no_source = token.from.get() == 0;
    if no_source {
        assert!(token.from.get() == 0);
        return false;
    }
    assert!(token.from.get() >= 1);
    let Some(firing) = s.firing(token.from) else {
        assert!(s.firing(token.from).is_none());
        return false;
    };
    assert!(s.firing(token.from).is_some());
    let slot_cancelled = s
        .slots
        .get(firing.node.as_usize())
        .is_some_and(|slot| slot.cancelled);
    let cancelled = firing.cancelled || slot_cancelled;
    if cancelled {
        assert!(firing.cancelled || slot_cancelled);
    } else {
        assert!(!firing.cancelled && !slot_cancelled);
    }
    cancelled
}

fn synthetic_cancel_ready(s: &State, n: NodeId, inputs: &[Token]) -> bool {
    let Some(node) = s.live.graph().nodes.get(n.as_usize()) else {
        assert!(s.live.graph().nodes.get(n.as_usize()).is_none());
        return false;
    };
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    let slot_cancelled = s.slots.get(n.as_usize()).is_some_and(|slot| slot.cancelled);
    let input_cancelled = inputs.iter().any(|token| cancelled_source(s, token));
    let cancelled = slot_cancelled || input_cancelled;
    let gated = !node.run_on_cancel || node.fanout.is_some();
    if cancelled && gated {
        assert!(cancelled);
        assert!(gated);
    }
    cancelled && gated
}

fn synthetic(status: Status, output: Value) -> Outcome {
    let outcome = Outcome::new(status, output);
    assert!(matches!(
        outcome.status,
        Status::Success
            | Status::PartialSuccess
            | Status::Failure
            | Status::TimedOut
            | Status::Skipped
            | Status::Cancelled
    ));
    assert!(outcome.status == status);
    assert!(Rc::strong_count(&outcome.output) == 1);
    outcome
}

fn next_firing_id(s: &State) -> Option<FiringId> {
    let next = s.firings.len().saturating_add(1);
    u32::try_from(next).ok().map(FiringId::new)
}

struct Completion {
    node: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    cancelled: bool,
    outcome: Outcome,
}

fn complete_without_work(s: &mut State, completion: Completion, o: &mut Out) {
    let Completion {
        node,
        generation,
        inputs,
        cancelled,
        outcome,
    } = completion;
    let Some(id) = next_firing_id(s) else {
        s.error(ErrorKind::Limit, o);
        return;
    };
    assert!(s.live.graph().nodes.get(node.as_usize()).is_some());
    s.firings.push(Firing {
        id,
        node,
        generation,
        attempt: 1,
        inputs,
        config: Rc::clone(&s.empty_config),
        stage: Stage::Admitting,
        cancelled,
        killed: false,
        started: false,
        late_timer: None,
        outcome: None,
        groups: Vec::new(),
    });
    state::opened(s, node);
    work::complete(s, id, outcome, o);
}

fn claim_slot(s: &mut State, n: NodeId, generation: u32, o: &mut Out) -> Option<(u32, bool)> {
    let slot_index = n.as_usize();
    let slot_len = s.slots.len();
    let Some(slot) = s.slots.get_mut(slot_index) else {
        s.error(ErrorKind::UnknownFiring, o);
        return None;
    };
    assert!(slot_index < slot_len);
    if slot.killed || slot.fired.contains(&generation) {
        return None;
    }
    slot.fired.insert(generation);
    Some((slot.count, slot.cancelled))
}

fn sorted_inputs(mut inputs: Vec<Token>) -> Vec<Token> {
    let mut index = 1usize;
    while index < inputs.len() {
        assert!(index < inputs.len());
        let mut previous = index;
        while previous > 0 {
            assert!(previous > 0);
            let Some(left) = inputs.get(previous - 1) else {
                break;
            };
            let Some(right) = inputs.get(previous) else {
                break;
            };
            if left.edge <= right.edge {
                break;
            }
            inputs.swap(previous - 1, previous);
            previous = previous.saturating_sub(1);
        }
        index = index.saturating_add(1);
    }
    assert!(index == inputs.len());
    assert!(inputs.windows(2).all(|pair| {
        pair.first()
            .is_some_and(|first| pair.last().is_some_and(|second| first.edge < second.edge))
    }));
    inputs
}

struct AdmitWithConfig {
    node: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    cancelled: bool,
}

fn admit_with_config(s: &mut State, call: AdmitWithConfig, o: &mut Out) {
    let AdmitWithConfig {
        node,
        generation,
        inputs,
        cancelled,
    } = call;
    let Ok(prepared) = env::prepare(s, node, generation, &inputs, 1) else {
        complete_without_work(
            s,
            Completion {
                node,
                generation,
                inputs,
                cancelled,
                outcome: synthetic(Status::Failure, Value::Null),
            },
            o,
        );
        s.error(ErrorKind::Evaluation, o);
        return;
    };
    let Some(config) = prepared else {
        let status = if cancelled {
            Status::Cancelled
        } else {
            Status::Skipped
        };
        complete_without_work(
            s,
            Completion {
                node,
                generation,
                inputs,
                cancelled,
                outcome: synthetic(status, Value::Null),
            },
            o,
        );
        return;
    };
    admit_firing(
        s,
        AdmitFiring {
            node,
            generation,
            inputs,
            cancelled,
            config,
        },
        o,
    );
}

struct AdmitFiring {
    node: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    cancelled: bool,
    config: Rc<Value>,
}

fn admit_firing(s: &mut State, call: AdmitFiring, o: &mut Out) {
    let AdmitFiring {
        node,
        generation,
        inputs,
        cancelled,
        config,
    } = call;
    let Some(id) = next_firing_id(s) else {
        s.error(ErrorKind::Limit, o);
        return;
    };
    assert!(s.live.graph().nodes.get(node.as_usize()).is_some());
    s.firings.push(Firing {
        id,
        node,
        generation,
        attempt: 1,
        inputs,
        config,
        stage: Stage::Admitting,
        cancelled,
        killed: false,
        started: false,
        late_timer: None,
        outcome: None,
        groups: Vec::new(),
    });
    state::opened(s, node);
    o.commands.push(Command::Admit {
        firing: Some(id),
        attempt: 1,
    });
}

struct ProcessInputs {
    node: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    forced: bool,
}

struct AdmitInputs {
    node: NodeId,
    generation: u32,
    inputs: Vec<Token>,
    cancelled: bool,
    count: u32,
    max_firings: u32,
    run_on_cancel: bool,
    fanout: bool,
    forced: bool,
}

fn bump_count(s: &mut State, node: NodeId, max_firings: u32) {
    if let Some(slot) = s.slots.get_mut(node.as_usize()) {
        assert!(slot.count < max_firings);
        slot.count = slot.count.saturating_add(1);
        assert!(slot.count <= max_firings);
    }
}

fn admit_inputs(s: &mut State, call: AdmitInputs, o: &mut Out) {
    let AdmitInputs {
        node,
        generation,
        inputs,
        cancelled,
        count,
        max_firings,
        run_on_cancel,
        fanout,
        forced,
    } = call;
    let cancel_completion = cancelled && (!run_on_cancel || fanout);
    if !guards::within_budget(count, max_firings) {
        if cancel_completion {
            if !forced {
                complete_without_work(
                    s,
                    Completion {
                        node,
                        generation,
                        inputs,
                        cancelled: true,
                        outcome: synthetic(Status::Cancelled, Value::Null),
                    },
                    o,
                );
            }
        } else {
            s.error(ErrorKind::Budget, o);
        }
        return;
    }
    bump_count(s, node, max_firings);
    if cancelled && !run_on_cancel {
        complete_without_work(
            s,
            Completion {
                node,
                generation,
                inputs,
                cancelled: true,
                outcome: synthetic(Status::Cancelled, Value::Null),
            },
            o,
        );
        return;
    }
    if fanout {
        if cancelled {
            complete_without_work(
                s,
                Completion {
                    node,
                    generation,
                    inputs,
                    cancelled: true,
                    outcome: synthetic(Status::Cancelled, Value::Null),
                },
                o,
            );
        } else {
            fan::expand(s, node, generation, inputs, o);
        }
        return;
    }
    admit_with_config(
        s,
        AdmitWithConfig {
            node,
            generation,
            inputs,
            cancelled,
        },
        o,
    );
}

fn process_inputs(s: &mut State, call: ProcessInputs, o: &mut Out) {
    let ProcessInputs {
        node,
        generation,
        inputs,
        forced,
    } = call;
    let Some((count, cancelled_slot)) = claim_slot(s, node, generation, o) else {
        return;
    };
    let Some(definition) = s.live.graph().nodes.get(node.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    assert!(s.live.graph().nodes.get(node.as_usize()).is_some());
    let sorted = sorted_inputs(inputs);
    assert!(sorted.iter().all(|item| valid_token(s, node, item)));
    let cancelled = cancelled_slot || sorted.iter().any(|item| cancelled_source(s, item));
    admit_inputs(
        s,
        AdmitInputs {
            node,
            generation,
            inputs: sorted,
            cancelled,
            count,
            max_firings: definition.max_firings,
            run_on_cancel: definition.run_on_cancel,
            fanout: definition.fanout.is_some(),
            forced,
        },
        o,
    );
}

fn park(s: &mut State, n: NodeId, generation: u32) {
    let present = s
        .parked
        .iter()
        .any(|(node, generation0)| *node == n && *generation0 == generation);
    if !present {
        s.parked.push_back((n, generation));
    }
}

fn unpark(s: &mut State, n: NodeId, generation: u32) {
    let Some(index) = s
        .parked
        .iter()
        .position(|(node, generation0)| *node == n && *generation0 == generation)
    else {
        return;
    };
    assert!(index < s.parked.len());
    assert!(s.parked.get(index).is_some());
    s.parked.remove(index);
}

fn process_immediate(s: &mut State, n: NodeId, token: Token, o: &mut Out) {
    assert!(valid_token(s, n, &token));
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    let generation = token.generation;
    let forced = token.from.get() == 0 && !token.is_empty_fan();
    let bypass_permit = synthetic_cancel_ready(s, n, std::slice::from_ref(&token));
    if !bypass_permit && !fan::permit(s, n) {
        let inputs = s.single_input(token);
        let Some(slot) = s.slots.get_mut(n.as_usize()) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        slot.pending.insert(generation, inputs);
        park(s, n, generation);
        return;
    }
    let inputs = s.single_input(token);
    assert!(inputs.iter().all(|item| valid_token(s, n, item)));
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    process_inputs(
        s,
        ProcessInputs {
            node: n,
            generation,
            inputs,
            forced,
        },
        o,
    );
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
}

fn process_pending(s: &mut State, n: NodeId, token: Token, o: &mut Out) {
    let generation = token.generation;
    let forced = token.from.get() == 0 && !token.is_empty_fan();
    let need = needed(s, n);
    let join = join_of(s, n);
    let can_fire = {
        let Some(slot) = s.slots.get_mut(n.as_usize()) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        let pending = slot.pending.entry(generation).or_default();
        pending.push(token);
        let present = counted(join, pending);
        guards::may_fire(false, forced, present, need)
    };
    if !can_fire {
        return;
    }
    fire_pending(s, n, generation, forced, o);
}

fn join_of(s: &State, n: NodeId) -> Option<Join> {
    s.live.graph().nodes.get(n.as_usize()).map(|node| node.join)
}

fn counted(join: Option<Join>, tokens: &[Token]) -> u32 {
    let real = tokens.iter().filter(|token| !token.is_empty_fan()).count();
    let poked = usize::from(tokens.iter().any(Token::is_empty_fan));
    let shared = match join {
        Some(Join::Any) => poked,
        Some(Join::Quorum(limit)) if limit <= 1 => poked,
        Some(Join::Quorum(_)) => 0,
        Some(Join::All) | None => 0,
    };
    u32::try_from(real.saturating_add(shared)).unwrap_or(u32::MAX)
}

fn poke_satisfies(s: &State, n: NodeId, need: u32) -> bool {
    match s.live.graph().nodes.get(n.as_usize()).map(|node| node.join) {
        Some(Join::Any) => true,
        Some(Join::All) => need == 0,
        Some(Join::Quorum(limit)) => limit <= 1,
        None => false,
    }
}

fn fire_pending(s: &mut State, n: NodeId, generation: u32, forced: bool, o: &mut Out) {
    let bypass_permit = s
        .slots
        .get(n.as_usize())
        .and_then(|slot| slot.pending.get(&generation))
        .is_some_and(|inputs| synthetic_cancel_ready(s, n, inputs));
    if !bypass_permit && !fan::permit(s, n) {
        park(s, n, generation);
        return;
    }
    let Some(slot) = s.slots.get_mut(n.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let Some(inputs) = slot.pending.remove(&generation) else {
        return;
    };
    assert!(inputs.iter().all(|item| valid_token(s, n, item)));
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    unpark(s, n, generation);
    process_inputs(
        s,
        ProcessInputs {
            node: n,
            generation,
            inputs,
            forced,
        },
        o,
    );
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
}

pub(super) fn recheck_pending(s: &mut State, o: &mut Out) {
    let mut ready: Vec<(NodeId, u32, bool)> = Vec::new();
    for (index, slot) in s.slots.iter().enumerate() {
        let Ok(raw) = u32::try_from(index) else {
            break;
        };
        let n = NodeId::new(raw);
        if slot.killed || slot.pending.is_empty() || !s.live.active(n) {
            continue;
        }
        let need = needed(s, n);
        let join = join_of(s, n);
        for (generation, tokens) in &slot.pending {
            let parked = s
                .parked
                .iter()
                .any(|(node, parked)| *node == n && parked == generation);
            if tokens.is_empty() || slot.fired.contains(generation) || parked {
                continue;
            }
            let forced = tokens
                .iter()
                .any(|token| token.from.get() == 0 && !token.is_empty_fan());
            let satisfied = guards::may_fire(false, forced, counted(join, tokens), need);
            if satisfied {
                ready.push((n, *generation, forced));
            }
        }
    }
    for (n, generation, forced) in ready {
        fire_pending(s, n, generation, forced, o);
    }
}

fn process(s: &mut State, n: NodeId, token: Token, o: &mut Out) {
    assert!(valid_token(s, n, &token));
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    if !s.live.active(n) {
        return;
    }
    let generation = token.generation;
    let poke = token.is_empty_fan();
    let forced = token.from.get() == 0 && !poke;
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
        let alone = pending.is_none_or(Vec::is_empty);
        if poke {
            alone && poke_satisfies(s, n, need)
        } else {
            alone && (forced || need <= 1)
        }
    };
    if immediate {
        process_immediate(s, n, token, o);
        return;
    }
    process_pending(s, n, token, o);
}

pub(super) fn arrive(s: &mut State, n: NodeId, token: Token, o: &mut Out) {
    assert!(valid_token(s, n, &token));
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    process(s, n, token, o);
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
}

pub(super) fn resume(s: &mut State, n: NodeId, generation: u32, o: &mut Out) {
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    let inputs = {
        let Some(slot) = s.slots.get_mut(n.as_usize()) else {
            return;
        };
        let Some(inputs) = slot.pending.remove(&generation) else {
            return;
        };
        inputs
    };
    assert!(inputs.iter().all(|item| valid_token(s, n, item)));
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
    let count = inputs.len();
    let mut processed = 0usize;
    for token in inputs {
        process(s, n, token, o);
        processed = processed.saturating_add(1);
        assert!(processed <= count);
    }
    assert!(processed == count);
    assert!(s.live.graph().nodes.get(n.as_usize()).is_some());
}
