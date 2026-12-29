use super::*;

fn active_nodes(s: &State) -> Vec<NodeId> {
    (0..s.live.graph().nodes.len())
        .filter_map(|index| {
            let node = u32::try_from(index).ok().map(NodeId::new)?;
            s.live.active(node).then_some(node)
        })
        .collect()
}

pub(super) fn begin(
    s: &mut State,
    context: Rc<Value>,
    entry: Option<NodeId>,
    execution: u32,
    max_executions: u32,
    prior_firings: Option<&std::collections::BTreeMap<NodeId, u32>>,
    o: &mut Out,
) {
    if s.phase != Phase::New {
        s.error(ErrorKind::InvalidEvent, o);
        return;
    }
    if entry.is_some_and(|node| !s.live.active(node)) {
        s.error(ErrorKind::UnknownEntryNode, o);
    }
    s.context = context;
    s.entry = entry;
    s.execution = execution;
    s.max_executions = max_executions.min(crate::limits::MAX_EXECUTIONS as u32);
    if let Some(prior) = prior_firings {
        for (node, count) in prior {
            if let Some(slot) = s.slots.get_mut(node.as_usize()) {
                slot.count = *count;
            }
        }
    }
    s.phase = Phase::Admitting;
    o.commands.push(Command::Admit {
        firing: None,
        attempt: 0,
    });
}

pub(super) fn decide(
    s: &mut State,
    firing: Option<FiringId>,
    attempt: u32,
    decision: Admission,
    o: &mut Out,
) {
    match firing {
        None => decide_run(s, attempt, decision, o),
        Some(id) => decide_attempt(s, id, attempt, decision, o),
    }
}

fn decide_run(s: &mut State, attempt: u32, decision: Admission, o: &mut Out) {
    if s.phase == Phase::Finished {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    if s.phase != Phase::Admitting || attempt != 0 {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    match decision {
        Admission::Admit => {
            s.phase = Phase::Live;
            for index in 0..s.entry.map_or(s.live.graph().entries.len(), |_| 1) {
                let Some(node) = s.entry.or_else(|| s.live.graph().entries.get(index).copied()) else {
                    continue;
                };
                if !s.live.active(node) {
                    s.error(ErrorKind::UnknownNode, o);
                    continue;
                }
                s.enqueue(Record::Emitted {
                    to: node,
                    token: Token {
                        edge: EdgeId::new(u32::MAX.saturating_sub(node.get())),
                        from: FiringId::new(0),
                        generation: 0,
                        payload: Rc::new(Value::Null),
                    },
                });
            }
        }
        Admission::Skip(_) => {
            s.error(ErrorKind::DecisionMismatch, o);
            s.phase = Phase::Finished;
            s.status = if s.root_cancel || s.root_kill {
                RunStatus::Cancelled
            } else {
                RunStatus::Failed
            };
            o.commands.push(Command::Finish {
                status: s.status,
                restart: None,
                never_ran: active_nodes(s),
            });
        }
        Admission::Block(_) => {
            s.error(ErrorKind::AdmissionBlocked, o);
            s.phase = Phase::Finished;
            s.status = if s.root_cancel || s.root_kill {
                RunStatus::Cancelled
            } else {
                RunStatus::Failed
            };
            o.commands.push(Command::Finish {
                status: s.status,
                restart: None,
                never_ran: active_nodes(s),
            });
        }
    }
}

fn decide_attempt(s: &mut State, id: FiringId, attempt: u32, decision: Admission, o: &mut Out) {
    if s.phase == Phase::Finished {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    let Some(firing) = s.firing(id) else {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    };
    if firing.killed || firing.stage != Stage::Admitting || firing.attempt != attempt {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    match decision {
        Admission::Admit => admit_attempt(s, id, attempt, o),
        Admission::Skip(outcome) => work::complete(s, id, outcome, o),
        Admission::Block(reason) => {
            s.error(ErrorKind::AdmissionBlocked, o);
            work::complete(
                s,
                id,
                {
                    let mut outcome = Outcome::new(Status::Failure, Value::Null);
                    outcome.class = Some("admission_blocked".to_owned());
                    outcome.message = Some(reason);
                    outcome
                },
                o,
            );
        }
    }
}

fn admit_attempt(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) {
    let (node, generation, killed) = {
        let Some(firing) = s.firing(id) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        (firing.node, firing.generation, firing.killed)
    };
    let Some(scope) = s.live.graph().nodes.get(node.as_usize()).map(|n| n.scope) else {
        s.error(ErrorKind::InvalidEvent, o);
        return;
    };
    if s.phase == Phase::Finished {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    if s.running >= crate::limits::MAX_RUNNING_STEPS {
        s.error(ErrorKind::Limit, o);
        work::complete(
            s,
            id,
            {
                let mut outcome = Outcome::new(Status::Failure, Value::Null);
                outcome.class = Some("limit".to_owned());
                outcome
            },
            o,
        );
        return;
    }
    if !s.held.get(scope.as_usize()).copied().unwrap_or(false) {
        if let Some(held) = s.held.get_mut(scope.as_usize()) {
            *held = true;
        }
        o.commands.push(Command::Acquire(scope));
    }
    if !guards::can_start(
        true,
        s.held.get(scope.as_usize()).copied().unwrap_or(false),
        killed,
        s.phase == Phase::Finished,
    ) {
        s.error(ErrorKind::ScopeFailed, o);
        return;
    }
    let Some(firing) = s.firing_mut(id) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    firing.stage = Stage::Running;
    let inputs = firing
        .inputs
        .iter()
        .map(|token| Token {
            edge: token.edge,
            from: token.from,
            generation: token.generation,
            payload: Rc::clone(&token.payload),
        })
        .collect();
    let config = Rc::clone(&firing.config);
    s.running = s.running.saturating_add(1);
    o.commands.push(Command::Start {
        firing: id,
        node,
        attempt,
        generation,
        scope,
        inputs,
        config,
    });
}
