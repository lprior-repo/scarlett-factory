use super::state::Slot;
use super::*;
use std::rc::Rc;

fn bands_match(source_slot: &Slot, target_slot: &Slot) -> bool {
    if source_slot.band.is_none() {
        return false;
    }
    if source_slot.band != target_slot.band {
        return false;
    }
    if source_slot.copy != target_slot.copy {
        return false;
    }
    true
}

fn same_band(s: &State, source: NodeId, target: NodeId) -> bool {
    assert!(s.slots.get(source.as_usize()).is_some());
    assert!(s.slots.get(target.as_usize()).is_some());
    let Some(source_slot) = s.slots.get(source.as_usize()) else {
        return false;
    };
    let Some(target_slot) = s.slots.get(target.as_usize()) else {
        return false;
    };
    bands_match(source_slot, target_slot)
}

fn output(s: &State, id: FiringId) -> Result<Rc<Value>, ErrorKind> {
    assert!(s.firing(id).is_some());
    let result = s
        .firing(id)
        .and_then(|firing| firing.outcome.as_ref())
        .map(|outcome| Rc::clone(&outcome.output))
        .ok_or(ErrorKind::UnknownFiring);
    assert_eq!(
        result.is_ok(),
        s.firing(id).is_some_and(|firing| firing.outcome.is_some())
    );
    result
}

fn pending_routes(s: &State) -> usize {
    let count = s
        .firings
        .iter()
        .filter(|firing| firing.stage == Stage::Routing)
        .count();
    assert_eq!(count, s.pending_routes);
    count
}

fn node_present(s: &State, node: NodeId) -> bool {
    s.live().graph().nodes.get(node.as_usize()).is_some()
}

pub(super) fn resolve(s: &mut State, id: FiringId, attempt: u32, choices: &[Choice], o: &mut Out) {
    let known = s
        .firing(id)
        .is_none_or(|firing| node_present(s, firing.node));
    assert!(known);
    pending_routes(s);
    resolve_inner(s, id, attempt, choices, o);
    pending_routes(s);
    assert!(known);
}

fn stage_error(s: &mut State, stage: Stage, phase: Phase, o: &mut Out) {
    let done_live = stage == Stage::Done;
    if done_live && phase == Phase::Live {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    s.error(ErrorKind::AfterFinish, o);
}

fn queue_choices(s: &mut State, id: FiringId, node: NodeId, choices: &[Choice], o: &mut Out) {
    let queued_before = s.queue.len();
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
        if edge.is_none() && fallthrough_error(s, id, node, index) {
            s.error(ErrorKind::Fallthrough, o);
        }
        assert!(edge_valid(s, edge));
        s.enqueue(Record::Applied {
            firing: id,
            group,
            edge,
        });
    }
    assert!(queued_edges_unique(s, id, queued_before));
}

fn fallthrough_error(s: &State, id: FiringId, node: NodeId, index: usize) -> bool {
    let issued = s.issued_groups.contains_key(&id);
    let groups = if issued {
        s.issued_groups.get(&id)
    } else {
        s.live.graph().nodes.get(node.as_usize()).map(|n| &n.groups)
    };
    groups
        .and_then(|groups| groups.get(index))
        .is_some_and(|value| value.fallthrough_error)
}

fn edge_valid(s: &State, edge: Option<EdgeId>) -> bool {
    let Some(edge) = edge else {
        return true;
    };
    let Some(value) = s.live().graph().edges.get(edge.as_usize()) else {
        return false;
    };
    node_present(s, value.to)
}

fn queued_edges_unique(s: &State, id: FiringId, from: usize) -> bool {
    let edges: Vec<EdgeId> = s
        .queue
        .iter()
        .skip(from)
        .filter_map(|record| match record {
            Record::Applied {
                firing,
                edge: Some(edge),
                ..
            } if *firing == id => Some(*edge),
            _ => None,
        })
        .collect();
    edges.iter().enumerate().all(|(index, edge)| {
        edges
            .get(..index)
            .is_none_or(|previous| previous.iter().all(|candidate| candidate != edge))
    })
}

fn try_restart(s: &mut State, id: FiringId, choices: &[Choice], o: &mut Out) -> Option<()> {
    let restart = choices.iter().enumerate().find_map(|(index, choice)| {
        let edge = choice.edge?;
        let value = s.live().graph().edges.get(edge.as_usize())?;
        let group = match u32::try_from(index) {
            Ok(group) => group,
            Err(_) => return None,
        };
        if value.restart {
            Some((group, edge, value.to))
        } else {
            None
        }
    });
    let (group, edge, target) = restart?;
    let allowed = s.execution.saturating_add(1) < s.max_executions;
    if !allowed {
        state::close(s, id);
        s.error(ErrorKind::RestartLimit, o);
        return None;
    }
    state::close(s, id);
    s.enqueue(Record::Applied {
        firing: id,
        group,
        edge: Some(edge),
    });
    stop::restart(s, target, o);
    None
}

fn choices_valid(s: &State, choices: &[Choice]) -> bool {
    let edges_known = choices.iter().all(|choice| edge_valid(s, choice.edge));
    assert!(edges_known);
    choices.iter().enumerate().all(|(index, choice)| {
        choice.edge.is_none_or(|edge| {
            choices
                .get(..index)
                .is_none_or(|previous| previous.iter().all(|item| item.edge != Some(edge)))
        })
    })
}

fn resolve_inner(s: &mut State, id: FiringId, attempt: u32, choices: &[Choice], o: &mut Out) {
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
        let stage = firing.stage;
        let phase = s.phase;
        stage_error(s, stage, phase, o);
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
    assert!(choices_valid(s, choices));
    let node = firing.node;
    if try_restart(s, id, choices, o).is_some() {
        return;
    }
    if choices.is_empty() {
        splice::seed(s, id);
        state::close(s, id);
        return;
    }
    queue_choices(s, id, node, choices, o);
}

pub(super) fn emit(s: &mut State, id: FiringId, group: u32, edge: Option<EdgeId>, o: &mut Out) {
    let pending_before = s.pending_routes;
    let was_routing = s
        .firing(id)
        .is_some_and(|firing| firing.stage == Stage::Routing);
    let known = s
        .firing(id)
        .is_none_or(|firing| node_present(s, firing.node));
    assert!(known);
    pending_routes(s);
    emit_inner(s, id, group, edge, o);
    let last = s.firing(id).is_some_and(|firing| {
        firing.groups.is_empty()
            || usize::try_from(group)
                .is_ok_and(|group| group >= firing.groups.len().saturating_sub(1))
    });
    let closes = last && was_routing;
    if last {
        splice::seed(s, id);
        state::close(s, id);
    }
    assert_eq!(
        Some(s.pending_routes),
        pending_before.checked_sub(usize::from(closes))
    );
    pending_routes(s);
}

fn emitted_count(s: &State, id: FiringId, edge: EdgeId) -> usize {
    let queued = s
        .queue
        .iter()
        .filter(|record| {
            matches!(record, Record::Emitted { token, .. } if token.edge == edge && token.from == id)
        })
        .count();
    let deferred = s
        .additions
        .iter()
        .flat_map(|barrier| &barrier.deferred)
        .filter(|record| {
            matches!(record, Record::Emitted { token, .. } if token.edge == edge && token.from == id)
        })
        .count();
    queued + deferred
}

fn mapped_payload(
    s: &mut State,
    id: FiringId,
    map: Option<&str>,
    o: &mut Out,
) -> Option<Rc<Value>> {
    let source = map?;
    let context = match env::after(s, id) {
        Ok(context) => context,
        Err(_) => {
            s.error(ErrorKind::Evaluation, o);
            return None;
        }
    };
    match env::eval(s, source, &context) {
        Ok(value) => Some(Rc::new(value)),
        Err(_) => {
            s.error(ErrorKind::Evaluation, o);
            Some(Rc::new(Value::Null))
        }
    }
}

fn emit_inner(s: &mut State, id: FiringId, _group: u32, edge: Option<EdgeId>, o: &mut Out) {
    let Some(edge_id) = edge else { return };
    let Some(edge_value) = s.live().graph().edges.get(edge_id.as_usize()) else {
        s.error(ErrorKind::InvalidRouting, o);
        return;
    };
    assert!(node_present(s, edge_value.to));
    assert!(s.slots.get(edge_value.to.as_usize()).is_some());
    if !s.live().edge_active(edge_id) {
        return;
    }
    if edge_value.restart {
        return;
    }
    let Some(source_node) = s.firing(id).map(|firing| firing.node) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    assert!(node_present(s, source_node));
    assert!(s.slots.get(source_node.as_usize()).is_some());
    let to = edge_value.to;
    let back = edge_value.back;
    let unmapped = edge_value.map.is_none();
    let map = edge_value.map.clone();
    let Some(payload) = mapped_payload(s, id, map.as_deref(), o) else {
        let Ok(payload) = output(s, id) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        if let Some(payload) = wrap_payload(
            s,
            WrapCall {
                id,
                source_node,
                to,
                payload,
                unmapped,
            },
        ) {
            dispatch(
                s,
                DispatchCall {
                    id,
                    edge_id,
                    to,
                    back,
                    payload,
                },
            );
        }
        return;
    };
    dispatch(
        s,
        DispatchCall {
            id,
            edge_id,
            to,
            back,
            payload,
        },
    );
}

struct WrapCall {
    id: FiringId,
    source_node: NodeId,
    to: NodeId,
    payload: Rc<Value>,
    unmapped: bool,
}

fn wrap_payload(s: &State, call: WrapCall) -> Option<Rc<Value>> {
    let WrapCall {
        id,
        source_node,
        to,
        payload,
        unmapped,
    } = call;
    if !unmapped {
        return Some(payload);
    }
    let firing = s.firing(id)?;
    let slot = s.slots.get(firing.node.as_usize())?;
    let Some(band) = slot.band else {
        return Some(payload);
    };
    let copy = slot.copy;
    if same_band(s, source_node, to) || s.bands.get(band).is_none() {
        return Some(payload);
    }
    Some(Rc::new(
        serde_json::json!({"index": copy, "value": payload}),
    ))
}

struct DispatchCall {
    id: FiringId,
    edge_id: EdgeId,
    to: NodeId,
    back: bool,
    payload: Rc<Value>,
}

fn dispatch(s: &mut State, call: DispatchCall) {
    let DispatchCall {
        id,
        edge_id,
        to,
        back,
        payload,
    } = call;
    let generation = s.firing(id).map_or(0, |firing| firing.generation);
    let generation = if back {
        generation.saturating_add(1)
    } else {
        generation
    };
    assert_eq!(emitted_count(s, id, edge_id), 0);
    splice::emit(
        s,
        id,
        Record::Emitted {
            to,
            token: Token {
                edge: edge_id,
                from: id,
                generation,
                payload,
            },
        },
    );
    assert_eq!(emitted_count(s, id, edge_id), 1);
}
