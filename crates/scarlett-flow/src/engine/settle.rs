use super::*;

pub(super) fn finish(s: &mut State, o: &mut Out) {
    if s.finished() {
        assert_eq!(s.phase, Phase::Finished);
        return;
    }
    assert_pre_finish(s);
    release_idle_scopes(s, o);
    assert_post_release(s);
    if s.phase == Phase::New
        || s.phase == Phase::Admitting
        || s.open != 0
        || s.pending_routes != 0
        || !s.parked.is_empty()
        || !s.queue.is_empty()
    {
        return;
    }
    assert_quiescent(s);
    let status = compute_status(s);
    assert_status_precedence(s, status);
    let never_ran = collect_never_ran(s);
    release_all_held(s, o);
    let restart = if s.root_cancel || s.root_kill {
        s.restart = None;
        None
    } else {
        s.restart.take()
    };
    assert_quiescent(s);
    s.phase = Phase::Finished;
    s.status = status;
    o.commands.push(Command::Finish {
        status,
        restart,
        never_ran,
    });
    assert_finished(s, status, o);
}

fn live_phase(s: &State) -> bool {
    matches!(s.phase, Phase::Live | Phase::New | Phase::Admitting)
}

fn assert_pre_finish(s: &State) {
    assert!(s.phase != Phase::Finished);
    assert!(live_phase(s));
    if s.open != 0 {
        assert!(s.running <= s.open);
    }
    if s.pending_routes != 0 {
        assert!(s.open > 0);
    }
}

fn assert_post_release(s: &State) {
    assert!(s.phase != Phase::Finished);
    assert!(live_phase(s));
    if s.open != 0 {
        assert!(s.running <= s.open);
    }
}

fn assert_quiescent(s: &State) {
    assert!(s.running == 0);
    assert!(s.open == 0);
    assert!(s.pending_routes == 0);
    assert!(s.parked.is_empty());
    assert!(s.queue.is_empty());
    assert!(s.phase == Phase::Live);
}

fn assert_status_precedence(s: &State, status: RunStatus) {
    assert!(matches!(
        status,
        RunStatus::Success | RunStatus::Failed | RunStatus::Cancelled
    ));
    if status != RunStatus::Cancelled {
        assert!(!s.root_cancel);
        assert!(!s.root_kill);
    }
    if status == RunStatus::Failed && s.errors.is_empty() && !s.untolerated {
        assert!(s.live.graph().finish.is_some() || publication_failed(s));
    }
}

fn assert_finished(s: &State, status: RunStatus, o: &Out) {
    assert!(s.phase == Phase::Finished);
    assert!(s.status == status);
    assert!(s.finished());
    assert!(s.running == 0);
    assert!(s.open == 0);
    assert!(s.pending_routes == 0);
    assert!(s.parked.is_empty());
    assert!(s.queue.is_empty());
    assert!(
        o.commands
            .last()
            .is_some_and(|command| matches!(command, Command::Finish { .. }))
    );
}

fn compute_status(s: &State) -> RunStatus {
    if s.root_cancel || s.root_kill {
        return RunStatus::Cancelled;
    }
    if !s.errors.is_empty() {
        return RunStatus::Failed;
    }
    if publication_failed(s) {
        return RunStatus::Failed;
    }
    if s.live.graph().finish.is_some() {
        return finish_node_status(s);
    }
    if s.untolerated {
        return RunStatus::Failed;
    }
    RunStatus::Success
}

fn publication_failed(s: &State) -> bool {
    s.firings.iter().any(|firing| {
        s.live.graph().nodes.get(firing.node.as_usize()).is_some_and(|node| node.kind == "publish")
            && firing.outcome.as_ref().is_some_and(|outcome| outcome.status.failed())
    })
}

fn finish_node_status(s: &State) -> RunStatus {
    let graph = s.live.graph();
    assert!(graph.finish.is_some());
    assert!(!s.root_cancel);
    assert!(!s.root_kill);
    assert!(s.errors.is_empty());
    let Some(finish_node) = graph.finish else {
        return RunStatus::Success;
    };
    assert!(finish_node.as_usize() < graph.nodes.len());
    assert!(finish_node.as_usize() < s.slots.len());
    match s.result(finish_node) {
        Some(result_value) => {
            if result_value.status.success() {
                RunStatus::Success
            } else {
                RunStatus::Failed
            }
        }
        None => RunStatus::Failed,
    }
}

fn collect_never_ran(s: &State) -> Vec<NodeId> {
    let mut never_ran = Vec::new();
    for index in 0..s.slots.len() {
        let Some(slot) = s.slots.get(index) else {
            return never_ran;
        };
        if slot.result.is_none() {
            let Ok(node_value) = u32::try_from(index) else {
                return never_ran;
            };
            let node_id = NodeId::new(node_value);
            if s.live.active(node_id) {
                never_ran.push(node_id);
            }
        }
    }
    never_ran
}

fn release_all_held(s: &mut State, o: &mut Out) {
    for index in 0..s.held.len() {
        let Some(held) = s.held.get(index).copied() else {
            return;
        };
        if held {
            let Ok(scope_value) = u32::try_from(index) else {
                return;
            };
            let scope_id = ScopeId::new(scope_value);
            if let Some(held_mut) = s.held.get_mut(index) {
                *held_mut = false;
            }
            o.commands.push(Command::Release(scope_id));
        }
    }
}

fn release_idle_scopes(s: &mut State, o: &mut Out) {
    if !s.queue.is_empty() || publication_pending(s) {
        return;
    }
    assert!(s.held.len() == s.scope_demand.len());
    assert!(s.scope_marks.len() == s.held.len());
    assert!(s.held.len() == s.live.graph().scopes.len());
    if !has_idle_held(s) {
        return;
    }
    let mut marks = std::mem::take(&mut s.scope_marks);
    marks.fill(false);

    mark_demand_scopes(s, &mut marks);
    mark_parked_scopes(s, &mut marks);
    if s.open != 0 {
        mark_open_slots(s, &mut marks);
    }
    s.scope_marks = marks;
    release_idle_held(s, o);
    assert!(s.scope_marks.len() == s.held.len());
}

fn publication_pending(s: &State) -> bool {
    s.firings.iter().any(|firing| {
        firing.stage != Stage::Done
            && firing.outcome.is_none()
            && s.live.graph().nodes.get(firing.node.as_usize())
                .is_some_and(|node| node.kind == "publish")
    })
}

fn has_idle_held(s: &State) -> bool {
    for index in 0..s.held.len() {
        let Some(held) = s.held.get(index).copied() else {
            return false;
        };
        let Some(demand) = s.scope_demand.get(index).copied() else {
            return false;
        };
        if held && demand == 0 {
            return true;
        }
    }
    false
}

fn mark_demand_scopes(s: &State, marks: &mut [bool]) {
    let graph = s.live.graph();
    assert_eq!(marks.len(), graph.scopes.len());
    for index in 0..s.scope_demand.len() {
        let Some(demand) = s.scope_demand.get(index).copied() else {
            return;
        };
        if demand != 0 {
            let Ok(scope_value) = u32::try_from(index) else {
                return;
            };
            mark_scope_chain(graph, marks, ScopeId::new(scope_value));
        }
    }
}

fn mark_parked_scopes(s: &State, marks: &mut [bool]) {
    let graph = s.live.graph();
    assert_eq!(marks.len(), graph.scopes.len());
    for index in 0..s.parked.len() {
        let Some((node_id, _)) = s.parked.get(index) else {
            return;
        };
        if let Some(node) = graph.nodes.get(node_id.as_usize()) {
            mark_scope_chain(graph, marks, node.scope);
        }
    }
}

fn mark_open_slots(s: &State, marks: &mut [bool]) {
    let graph = s.live.graph();
    assert_eq!(marks.len(), graph.scopes.len());
    for index in 0..s.slots.len() {
        let Some(slot) = s.slots.get(index) else {
            return;
        };
        if !slot.pending.is_empty() {
            let Ok(node_value) = u32::try_from(index) else {
                return;
            };
            let node_id = NodeId::new(node_value);
            if s.live.active(node_id) {
                if let Some(node) = graph.nodes.get(index) {
                    mark_scope_chain(graph, marks, node.scope);
                }
            }
        }
    }
}

fn release_idle_held(s: &mut State, o: &mut Out) {
    for index in 0..s.held.len() {
        let Some(held) = s.held.get(index).copied() else {
            return;
        };
        let Some(marked) = s.scope_marks.get(index).copied() else {
            return;
        };
        if held && !marked {
            let Ok(scope_value) = u32::try_from(index) else {
                return;
            };
            let scope_id = ScopeId::new(scope_value);
            if let Some(held_mut) = s.held.get_mut(index) {
                *held_mut = false;
            }
            o.commands.push(Command::Release(scope_id));
        }
    }
}

fn mark_scope_chain(graph: &Graph, marks: &mut [bool], mut scope: ScopeId) {
    for _ in 0..marks.len() {
        let Some(marked) = marks.get_mut(scope.as_usize()) else {
            return;
        };
        if *marked {
            return;
        }
        *marked = true;
        let Some(parent) = graph
            .scopes
            .get(scope.as_usize())
            .and_then(|scope_value| scope_value.parent)
        else {
            return;
        };
        scope = parent;
    }
}
