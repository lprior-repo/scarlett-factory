use super::*;
use std::rc::Rc;

fn same_band(s: &State, source: NodeId, target: NodeId) -> bool {
    let Some(source_slot) = s.slots.get(source.as_usize()) else {
        return false;
    };
    let Some(target_slot) = s.slots.get(target.as_usize()) else {
        return false;
    };
    source_slot.band.is_some()
        && source_slot.band == target_slot.band
        && source_slot.copy == target_slot.copy
}

fn output(s: &State, id: FiringId) -> Result<Rc<Value>, ErrorKind> {
    s.firing(id)
        .and_then(|firing| firing.outcome.as_ref())
        .map(|outcome| Rc::clone(&outcome.output))
        .ok_or(ErrorKind::UnknownFiring)
}

pub(super) fn resolve(s: &mut State, id: FiringId, attempt: u32, choices: &[Choice], o: &mut Out) {
    let Some(firing) = s.firing(id) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    if firing.killed {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    if firing.attempt != attempt {
        s.error(ErrorKind::WrongAttempt, o);
        return;
    }
    if firing.stage != Stage::Routing {
        let kind = if firing.stage == Stage::Done && s.phase == Phase::Live {
            ErrorKind::UnknownDecision
        } else {
            ErrorKind::AfterFinish
        };
        s.error(kind, o);
        return;
    }
    if !guards::can_route(firing.killed, false) {
        s.error(ErrorKind::RoutingBlocked, o);
        s.untolerated = true;
        state::close(s, id);
        return;
    }
    if let Err(kind) = choose::validate(s, id, choices) {
        state::close(s, id);
        s.error(kind, o);
        return;
    }
    let node = firing.node;
    let restart = choices.iter().enumerate().find_map(|(index, choice)| {
        let edge = choice.edge?;
        let value = s.live().graph().edges.get(edge.as_usize())?;
        let group = u32::try_from(index).ok()?;
        value.restart.then_some((group, edge, value.to))
    });
    if let Some((group, edge, target)) = restart {
        let allowed = s.execution.saturating_add(1) < s.max_executions;
        if !allowed {
            state::close(s, id);
            s.error(ErrorKind::RestartLimit, o);
            return;
        }
        state::close(s, id);
        s.enqueue(Record::Applied {
            firing: id,
            group,
            edge: Some(edge),
        });
        stop::restart(s, target, o);
        return;
    }
    if choices.is_empty() {
        splice::seed(s, id);
        state::close(s, id);
        return;
    }
    for (index, choice) in choices.iter().enumerate() {
        let Ok(group) = u32::try_from(index) else {
            s.error(ErrorKind::InvalidRouting, o);
            state::close(s, id);
            return;
        };
        let edge = choice.edge;
        if choice.blocked {
            s.error(ErrorKind::RoutingBlocked, o);
            s.enqueue(Record::Applied {
                firing: id,
                group,
                edge: None,
            });
            continue;
        }
        if edge.is_none() {
            let fallthrough = s.issued_groups.get(&id)
                .or_else(|| s.live.graph().nodes.get(node.as_usize()).map(|node| &node.groups))
                .and_then(|groups| groups.get(index))
                .is_some_and(|value| value.fallthrough_error);
            if fallthrough {
                s.error(ErrorKind::Fallthrough, o);
            }
        }
        s.enqueue(Record::Applied {
            firing: id,
            group,
            edge,
        });
    }
}

pub(super) fn emit(s: &mut State, id: FiringId, group: u32, edge: Option<EdgeId>, o: &mut Out) {
    emit_inner(s, id, group, edge, o);
    let last = s.firing(id).is_some_and(|firing| {
        firing.groups.is_empty()
            || usize::try_from(group)
                .is_ok_and(|group| group >= firing.groups.len().saturating_sub(1))
    });
    if last {
        splice::seed(s, id);
        state::close(s, id);
    }
}

fn emit_inner(s: &mut State, id: FiringId, _group: u32, edge: Option<EdgeId>, o: &mut Out) {
    let Some(edge_id) = edge else { return };
    let Some(edge_value) = s.live().graph().edges.get(edge_id.as_usize()) else {
        s.error(ErrorKind::InvalidRouting, o);
        return;
    };
    if !s.live().edge_active(edge_id) {
        return;
    }
    if edge_value.restart {
        return;
    }
    let Some((source_node, firing_generation, firing_copy, firing_band)) =
        s.firing(id).map(|firing| {
            (
                firing.node,
                firing.generation,
                s.slots
                    .get(firing.node.as_usize())
                    .map_or(0, |slot| slot.copy),
                s.slots
                    .get(firing.node.as_usize())
                    .and_then(|slot| slot.band),
            )
        })
    else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let mapped = if let Some(source) = edge_value.map.as_deref() {
        let context = match env::after(s, id) {
            Ok(context) => context,
            Err(_) => {
                s.error(ErrorKind::Evaluation, o);
                return;
            }
        };
        Some(env::eval(s, source, &context).map_err(|_| ErrorKind::Evaluation))
    } else {
        None
    };
    let to = edge_value.to;
    let back = edge_value.back;
    let unmapped = edge_value.map.is_none();
    let mut payload = match mapped {
        Some(Ok(mapped)) => Rc::new(mapped),
        Some(Err(kind)) => {
            s.error(kind, o);
            Rc::new(Value::Null)
        }
        None => {
            let Ok(payload) = output(s, id) else {
                s.error(ErrorKind::UnknownFiring, o);
                return;
            };
            payload
        }
    };
    if unmapped {
        if let Some(band) = firing_band {
            if !same_band(s, source_node, to) && s.bands.get(band).is_some() {
                payload = Rc::new(serde_json::json!({"index": firing_copy, "value": payload}));
            }
        }
    }
    let generation = if back {
        firing_generation.saturating_add(1)
    } else {
        firing_generation
    };
    splice::emit(s, id, Record::Emitted {
        to,
        token: Token {
            edge: edge_id,
            from: id,
            generation,
            payload,
        },
    });
}
