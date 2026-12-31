use super::*;

pub(super) fn finish(s: &mut State, o: &mut Out) {
    if s.phase == Phase::Finished {
        return;
    }
    release_idle_scopes(s, o);
    if s.phase == Phase::New
        || s.phase == Phase::Admitting
        || s.open != 0
        || s.pending_routes != 0
        || !s.parked.is_empty()
        || !s.queue.is_empty()
    {
        return;
    }

    let status = if s.root_cancel || s.root_kill {
        RunStatus::Cancelled
    } else if !s.errors.is_empty() {
        RunStatus::Failed
    } else if s.untolerated {
        RunStatus::Failed
    } else if let Some(node) = s.live.graph().finish {
        match s.result(node) {
            Some(result) if result.status.success() => RunStatus::Success,
            _ => RunStatus::Failed,
        }
    } else {
        RunStatus::Success
    };

    let mut never_ran = Vec::new();
    for (index, slot) in s.slots.iter().enumerate() {
        if slot.result.is_none() && s.live.active(NodeId::new(index as u32)) {
            never_ran.push(NodeId::new(index as u32));
        }
    }

    for (index, held) in s.held.iter_mut().enumerate() {
        if *held {
            *held = false;
            o.commands
                .push(Command::Release(ScopeId::new(index as u32)));
        }
    }

    let restart = if s.root_cancel || s.root_kill {
        s.restart = None;
        None
    } else {
        s.restart.take()
    };

    s.phase = Phase::Finished;
    s.status = status;
    o.commands.push(Command::Finish {
        status,
        restart,
        never_ran,
    });
}

fn release_idle_scopes(s: &mut State, o: &mut Out) {
    if !s.queue.is_empty()
        || s.held
            .iter()
            .zip(&s.scope_demand)
            .all(|(held, demand)| !held || *demand != 0)
    {
        return;
    }
    s.scope_marks.fill(false);
    let graph = s.live.graph();
    let marks = &mut s.scope_marks;
    for index in 0..s.scope_demand.len() {
        if s.scope_demand[index] != 0 {
            mark_scope_chain(graph, marks, ScopeId::new(index as u32));
        }
    }
    for (node, _) in &s.parked {
        if let Some(node) = graph.nodes.get(node.as_usize()) {
            mark_scope_chain(graph, marks, node.scope);
        }
    }
    if s.open != 0 {
        for (index, slot) in s.slots.iter().enumerate() {
            if !slot.pending.is_empty() {
                let node = NodeId::new(index as u32);
                if s.live.active(node) {
                    if let Some(node) = graph.nodes.get(index) {
                        mark_scope_chain(graph, marks, node.scope);
                    }
                }
            }
        }
    }
    for index in 0..s.held.len() {
        if s.held[index] && !s.scope_marks.get(index).copied().unwrap_or(false) {
            let scope = ScopeId::new(index as u32);
            s.held[index] = false;
            o.commands.push(Command::Release(scope));
        }
    }
}

fn mark_scope_chain(graph: &Graph, marks: &mut [bool], mut scope: ScopeId) {
    loop {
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
            .and_then(|scope| scope.parent)
        else {
            return;
        };
        scope = parent;
    }
}
