use super::*;

fn active_nodes(s: &State) -> Vec<NodeId> {
    let node_count = s.live.graph().nodes.len();
    assert!(node_count <= crate::limits::MAX_GRAPH_NODES);
    let mut nodes = Vec::new();
    let mut visited = 0usize;
    for index in 0..node_count {
        visited = visited.saturating_add(1);
        let node = match u32::try_from(index) {
            Ok(raw) => NodeId::new(raw),
            Err(_) => continue,
        };
        if s.live.active(node) {
            nodes.push(node);
        }
    }
    assert_eq!(visited, node_count);
    let result_bound = nodes.len();
    assert!(result_bound <= node_count);
    let mut checked = 0usize;
    for node in &nodes {
        checked = checked.saturating_add(1);
        assert!(s.live.active(*node));
    }
    assert_eq!(checked, result_bound);
    nodes
}

#[allow(clippy::too_many_arguments)]
pub(super) fn begin(
    s: &mut State,
    context: Rc<Value>,
    entry: Option<NodeId>,
    execution: u32,
    max_executions: u32,
    rules: Result<super::rules::Rules, ErrorKind>,
    prior_firings: Option<&std::collections::BTreeMap<NodeId, u32>>,
    o: &mut Out,
) {
    let node_count = s.live.graph().nodes.len();
    assert!(node_count <= crate::limits::MAX_GRAPH_NODES);
    let command_count = o.commands.len();
    if s.phase != Phase::New {
        s.error(ErrorKind::InvalidEvent, o);
        assert_eq!(o.commands.len(), command_count);
        return;
    }
    let Ok(rules) = rules else {
        s.error(ErrorKind::UnsupportedRules, o);
        s.status = RunStatus::Failed;
        s.phase = Phase::Finished;
        assert_eq!(o.commands.len(), command_count);
        return;
    };
    s.rules = rules;
    if entry.is_some_and(|node| !s.live.active(node)) {
        s.error(ErrorKind::UnknownEntryNode, o);
    }
    let execution_limit =
        u32::try_from(crate::limits::MAX_EXECUTIONS).map_or(u32::MAX, |limit| limit);
    s.context = context;
    s.entry = entry;
    s.execution = execution;
    s.max_executions = max_executions.min(execution_limit);
    if let Some(prior) = prior_firings {
        let prior_bound = prior.len();
        assert!(prior_bound <= crate::limits::MAX_GRAPH_NODES);
        let mut visited = 0usize;
        for (node, count) in prior {
            visited = visited.saturating_add(1);
            if let Some(slot) = s.slots.get_mut(node.as_usize()) {
                slot.count = *count;
            }
        }
        assert_eq!(visited, prior_bound);
    }
    s.phase = Phase::Admitting;
    o.commands.push(Command::Admit {
        firing: None,
        attempt: 0,
    });
    assert_eq!(s.phase, Phase::Admitting);
    assert!(o.commands.len() > command_count);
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
        assert_eq!(s.phase, Phase::Finished);
        return;
    }
    if s.phase != Phase::Admitting || attempt != 0 {
        s.error(ErrorKind::UnknownDecision, o);
        assert_ne!(s.phase, Phase::Live);
        return;
    }
    assert_eq!(s.phase, Phase::Admitting);
    assert_eq!(attempt, 0);
    match decision {
        Admission::Admit => admit_entries(s, o),
        Admission::Skip(_) => finish_run(s, ErrorKind::DecisionMismatch, o),
        Admission::Block(_) => finish_run(s, ErrorKind::AdmissionBlocked, o),
    }
}

fn decide_attempt(s: &mut State, id: FiringId, attempt: u32, decision: Admission, o: &mut Out) {
    if s.phase == Phase::Finished {
        s.error(ErrorKind::AfterFinish, o);
        assert_eq!(s.phase, Phase::Finished);
        return;
    }
    let Some(firing) = s.firing(id) else {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    };
    if firing.killed {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    if firing.stage != Stage::Admitting {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    if firing.attempt != attempt {
        s.error(ErrorKind::UnknownDecision, o);
        return;
    }
    assert!(!firing.killed);
    assert_eq!(firing.stage, Stage::Admitting);
    assert_eq!(firing.attempt, attempt);
    match decision {
        Admission::Admit => admit_attempt(s, id, attempt, o),
        Admission::Skip(outcome) => work::complete(s, id, outcome, o),
        Admission::Block(reason) => {
            s.error(ErrorKind::AdmissionBlocked, o);
            complete_failure(s, id, "admission_blocked", Some(reason), o);
        }
    }
}

fn admit_attempt(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) {
    let running_bound = crate::limits::MAX_RUNNING_STEPS;
    assert!(s.running <= running_bound);
    let (node, generation, killed) = {
        let Some(firing) = s.firing(id) else {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        };
        (firing.node, firing.generation, firing.killed)
    };
    let Some(scope) = s
        .live
        .graph()
        .nodes
        .get(node.as_usize())
        .map(|graph_node| graph_node.scope)
    else {
        s.error(ErrorKind::InvalidEvent, o);
        return;
    };
    if s.phase == Phase::Finished {
        s.error(ErrorKind::AfterFinish, o);
        assert_eq!(s.phase, Phase::Finished);
        return;
    }
    if s.running >= running_bound {
        s.error(ErrorKind::Limit, o);
        complete_failure(s, id, "limit", None, o);
        return;
    }
    acquire_scope(s, scope, o);
    let scope_held = s.held.get(scope.as_usize()).is_some_and(|held| *held);
    assert!(scope_held);
    if !guards::can_start(true, scope_held, killed, s.phase == Phase::Finished) {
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
    assert_eq!(firing.stage, Stage::Running);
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
    assert!(s.running <= running_bound);
    assert!(matches!(o.commands.last(), Some(Command::Start { .. })));
}

fn admit_entries(s: &mut State, o: &mut Out) {
    s.phase = Phase::Live;
    let entry_bound = s.entry.map_or(s.live.graph().entries.len(), |_| 1);
    assert!(entry_bound <= crate::limits::MAX_GRAPH_NODES);
    let mut visited = 0usize;
    for index in 0..entry_bound {
        visited = visited.saturating_add(1);
        let node = s
            .entry
            .or_else(|| s.live.graph().entries.get(index).copied());
        if let Some(node) = node {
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
    assert_eq!(visited, entry_bound);
    assert_eq!(s.phase, Phase::Live);
}

fn finish_run(s: &mut State, kind: ErrorKind, o: &mut Out) {
    s.error(kind, o);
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
    assert_eq!(s.phase, Phase::Finished);
    assert!(matches!(o.commands.last(), Some(Command::Finish { .. })));
}

fn acquire_scope(s: &mut State, scope: ScopeId, o: &mut Out) {
    let scope_held = s.held.get(scope.as_usize()).is_some_and(|held| *held);
    if !scope_held {
        if let Some(held) = s.held.get_mut(scope.as_usize()) {
            *held = true;
        }
        o.commands.push(Command::Acquire(scope));
    }
    if !scope_held {
        assert!(matches!(o.commands.last(), Some(Command::Acquire(_))));
    }
}

fn complete_failure(
    s: &mut State,
    id: FiringId,
    class: &str,
    message: Option<String>,
    o: &mut Out,
) {
    let mut outcome = Outcome::new(Status::Failure, Value::Null);
    outcome.class = Some(class.to_owned());
    outcome.message = message;
    assert_eq!(outcome.class.as_deref(), Some(class));
    work::complete(s, id, outcome, o);
}
