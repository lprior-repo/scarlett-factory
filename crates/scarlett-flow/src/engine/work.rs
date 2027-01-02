use super::env::PrepareError;
use super::*;
use std::rc::Rc;

struct FiringView {
    stage: Stage,
    killed: bool,
    cancelled: bool,
    started: bool,
    late_timer: Option<u32>,
    attempt: u32,
    generation: u32,
    node: NodeId,
    restart: bool,
}

fn view(s: &State, id: FiringId) -> Option<FiringView> {
    let offset = id.get().checked_sub(1)?;
    let index = match usize::try_from(offset) {
        Ok(index) => index,
        Err(_) => return None,
    };
    let firing = s.firings.get(index)?;
    if firing.id != id {
        return None;
    }
    assert!(in_range(index, s.firings.len()));
    assert!(s.firings.get(index).is_some_and(|item| item.id == id));
    Some(FiringView {
        stage: firing.stage,
        killed: firing.killed,
        cancelled: firing.cancelled,
        started: firing.started,
        late_timer: firing.late_timer,
        attempt: firing.attempt,
        generation: firing.generation,
        node: firing.node,
        restart: s.restart.is_some(),
    })
}

fn in_range(value: usize, limit: usize) -> bool {
    value < limit
}

fn expected_attempt(firing: &FiringView, attempt: u32) -> bool {
    firing.attempt == attempt
}

fn node_known(s: &State, node: NodeId) -> bool {
    let known = s.live.graph().nodes.get(node.as_usize()).is_some();
    if !known {
        assert!(!s.live.active(node));
    }
    known
}

fn invariants_hold(s: &State, node: NodeId) -> bool {
    let bounded = s.running <= s.open;
    let known = node_known(s, node);
    if !bounded {
        assert!(s.running > s.open);
    }
    if known {
        assert!(s.live.graph().nodes.get(node.as_usize()).is_some());
    }
    bounded && known
}

fn assert_not_shadowed<T>(previous: Option<T>, next: Option<T>) -> bool
where
    T: PartialEq,
{
    match (previous, next) {
        (None, None) => true,
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(previous), Some(next)) => previous == next,
    }
}

fn valid(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) -> bool {
    let Some(firing) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(s.firing(id).is_none());
        return false;
    };
    if !expected_attempt(&firing, attempt) {
        s.error(ErrorKind::WrongAttempt, o);
        return false;
    }
    assert!(s.firing(id).is_some());
    assert!(expected_attempt(&firing, attempt));
    true
}

pub(super) fn started(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) {
    if !valid(s, id, attempt, o) {
        return;
    }
    let Some(firing) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(s.firing(id).is_none());
        return;
    };
    if firing.stage != Stage::Running {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    assert!(firing.attempt >= 1);
    assert!(invariants_hold(s, firing.node));
    assert!(in_range(firing.attempt as usize, usize::MAX));
    if firing.started {
        return;
    }
    if let Some(item) = s.firing_mut(id) {
        item.started = true;
    }
    assert!(s.firing(id).is_some_and(|item| item.started));
    assert!(invariants_hold(s, firing.node));
}

pub(super) fn finished(s: &mut State, id: FiringId, attempt: u32, outcome: Outcome, o: &mut Out) {
    let Some(pre) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(s.firing(id).is_none());
        return;
    };
    if attempt == 0 && !expected_attempt(&pre, attempt) {
        return;
    }
    if !valid(s, id, attempt, o) {
        return;
    }
    let Some(firing) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    assert!(expected_attempt(&firing, attempt));
    if firing.stage == Stage::Waiting {
        s.error(ErrorKind::UnexpectedRetry, o);
        return;
    }
    if firing.stage != Stage::Running {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    assert!(firing.attempt >= 1);
    assert!(invariants_hold(s, firing.node));
    if firing.killed || firing.restart {
        complete(s, id, outcome, o);
        return;
    }
    if outcome.status == Status::Failure
        && matches!(outcome.class.as_deref(), Some("checkpoint" | "workspace_checkpoint_failed"))
    {
        stopped(s, id, outcome, &firing, o);
        stop::checkpoint_failed(s, o);
        return;
    }
    resolved(s, id, outcome, &firing, o);
}

fn resolved(s: &mut State, id: FiringId, outcome: Outcome, firing: &FiringView, o: &mut Out) {
    assert!(firing.stage == Stage::Running);
    assert!(assert_not_shadowed(
        None::<Outcome>,
        Some(outcome.to_owned())
    ));
    let mut payload = outcome;
    let Some(splice_request) = payload.splice.take() else {
        assert!(payload.splice.is_none());
        scheduled(s, id, payload, firing, o);
        return;
    };
    let payload = if !payload.status.success() || splice::install(s, id, splice_request, o).is_ok()
    {
        payload
    } else {
        let mut fallback = Outcome::new(Status::Failure, Value::Null);
        fallback.class = Some("invalid_splice".to_owned());
        assert!(!fallback.status.success());
        assert!(fallback.class.is_some());
        fallback
    };
    assert!(payload.splice.is_none());
    scheduled(s, id, payload, firing, o);
}

fn scheduled(s: &mut State, id: FiringId, outcome: Outcome, firing: &FiringView, o: &mut Out) {
    assert!(firing.stage == Stage::Running);
    assert!(firing.attempt >= 1);
    assert!(invariants_hold(s, firing.node));
    let Some(node) = s.live.graph().nodes.get(firing.node.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(!node_known(s, firing.node));
        return;
    };
    let Some(delay_ms) = retry::delay(&node.retry, &outcome, firing.attempt) else {
        assert!(retry::delay(&node.retry, &outcome, firing.attempt).is_none());
        concluded(s, id, outcome, firing, o);
        return;
    };
    if firing.cancelled {
        complete(s, id, outcome, o);
        return;
    }
    if let Some(item) = s.firing_mut(id) {
        item.stage = Stage::Waiting;
        item.outcome = Some(outcome.to_owned());
        item.late_timer = Some(firing.attempt);
    }
    s.running = s.running.saturating_sub(1);
    assert!(
        s.firing(id)
            .is_some_and(|item| item.stage == Stage::Waiting)
    );
    assert!(s.firing(id).is_some_and(|item| item.attempt >= 1));
    assert!(invariants_hold(s, firing.node));
    o.commands.push(Command::Retry {
        firing: id,
        attempt: firing.attempt,
        delay_ms,
    });
}

fn concluded(s: &mut State, id: FiringId, outcome: Outcome, firing: &FiringView, o: &mut Out) {
    assert!(firing.stage == Stage::Running);
    assert!(firing.attempt >= 1);
    assert!(invariants_hold(s, firing.node));
    let Some(node) = s.live.graph().nodes.get(firing.node.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let exhausted = firing.attempt >= node.retry.attempts;
    let mut final_outcome = outcome;
    if !firing.cancelled
        && retry::eligible(&node.retry, &final_outcome)
        && exhausted
        && node.retry.accept_partial
    {
        final_outcome = partial(&final_outcome);
    }
    assert!(assert_not_shadowed(
        None::<Outcome>,
        Some(final_outcome.to_owned())
    ));
    if exhausted {
        assert!(firing.attempt >= node.retry.attempts);
    }
    complete(s, id, final_outcome, o);
}

fn partial(outcome: &Outcome) -> Outcome {
    assert!(!outcome.status.success());
    let mut accepted = Outcome::new(Status::PartialSuccess, Value::Null);
    accepted.output = Rc::clone(&outcome.output);
    accepted.class = outcome.class.to_owned();
    accepted.kv = outcome.kv.to_owned();
    accepted.message = outcome.message.to_owned();
    accepted.metrics = outcome.metrics.to_owned();
    accepted.original = Some(Box::new(outcome.to_owned()));
    assert!(accepted.status == Status::PartialSuccess);
    assert!(accepted.output == outcome.output);
    assert!(accepted.original.is_some());
    accepted
}

pub(super) fn elapsed(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) {
    let Some(timing) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(s.firing(id).is_none());
        return;
    };
    let due = timing.late_timer == Some(attempt) && timing.stage == Stage::Waiting;
    if !due {
        stale_timer(s, id, attempt, &timing, o);
        return;
    }
    if let Some(item) = s.firing_mut(id) {
        item.late_timer = None;
    }
    let Some(firing) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    assert!(firing.late_timer.is_none());
    assert!(firing.attempt >= 1);
    assert!(in_range(attempt as usize, usize::MAX));
    assert!(invariants_hold(s, firing.node));
    let next = attempt.saturating_add(1);
    let Some(inputs) = s.firing(id).map(|item| item.inputs.clone()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let config = match env::prepare_firing(s, firing.node, firing.generation, &inputs, next) {
        Ok(Some(config)) => config,
        Ok(None) => {
            complete(s, id, Outcome::new(Status::Skipped, Value::Null), o);
            return;
        }
        Err(PrepareError::IfEval) => {
            complete(s, id, Outcome::new(Status::Failure, Value::Null), o);
            return;
        }
        Err(PrepareError::Other(kind)) => {
            s.error(kind, o);
            complete(s, id, Outcome::new(Status::Failure, Value::Null), o);
            return;
        }
    };
    if let Some(item) = s.firing_mut(id) {
        item.attempt = next;
        item.stage = Stage::Admitting;
        item.started = false;
        item.outcome = None;
        item.config = Rc::clone(&config);
    }
    assert!(
        s.firing(id)
            .is_some_and(|item| item.stage == Stage::Admitting)
    );
    assert!(s.firing(id).is_some_and(|item| item.attempt == next));
    assert!(s.firing(id).is_some_and(|item| item.attempt >= 1));
    assert!(s.firing(id).is_some_and(|item| !item.started));
    assert!(invariants_hold(s, firing.node));
    if let Ok(next_index) = usize::try_from(next) {
        assert!(in_range(next_index, usize::MAX));
    }
    o.commands.push(Command::Admit {
        firing: Some(id),
        attempt: next,
    });
}

fn stale_timer(s: &mut State, id: FiringId, attempt: u32, timing: &FiringView, o: &mut Out) {
    if timing.late_timer == Some(attempt) {
        assert!(timing.stage != Stage::Waiting);
    }
    if timing.killed && timing.stage == Stage::Done {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(s.firing(id).is_some_and(|item| item.stage == Stage::Done));
        return;
    }
    if timing.attempt > attempt && matches!(timing.stage, Stage::Admitting | Stage::Running) {
        s.error(ErrorKind::UnexpectedRetry, o);
        return;
    }
    if attempt > timing.attempt {
        s.error(ErrorKind::UnexpectedRetry, o);
        return;
    }
    if timing.attempt != attempt {
        s.error(ErrorKind::WrongAttempt, o);
        assert!(timing.attempt != attempt);
        return;
    }
    s.error(ErrorKind::AfterFinish, o);
}

pub(super) fn complete(s: &mut State, id: FiringId, outcome: Outcome, o: &mut Out) {
    let Some(firing) = view(s, id) else {
        s.error(ErrorKind::UnknownFiring, o);
        assert!(s.firing(id).is_none());
        return;
    };
    if firing.stage == Stage::Done {
        return;
    }
    assert!(firing.stage != Stage::Done);
    assert!(invariants_hold(s, firing.node));
    if firing.stage == Stage::Running || firing.stage == Stage::Waiting {
        assert!(firing.attempt >= 1);
    }
    if !s.root_cancel && !s.root_kill && !s.errors.is_empty() {
        s.status = RunStatus::Failed;
    }
    if firing.killed || firing.restart {
        stopped(s, id, outcome, &firing, o);
        return;
    }
    routed(s, id, outcome, &firing, o);
}

fn stopped(s: &mut State, id: FiringId, outcome: Outcome, firing: &FiringView, o: &mut Out) {
    if firing.killed {
        if !s.live.active(firing.node) {
            state::close(s, id);
            assert!(s.firing(id).is_some_and(|item| item.stage == Stage::Done));
            assert!(s.running <= s.open);
            return;
        }
    }
    if !node_known(s, firing.node) {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    }
    assert!(node_known(s, firing.node));
    record_final(s, id, firing, &outcome);
    if let Some(item) = s.firing_mut(id) {
        item.outcome = Some(outcome);
    }
    state::close(s, id);
    assert!(s.firing(id).is_some_and(|item| item.stage == Stage::Done));
    assert!(node_known(s, firing.node));
    assert!(s.running <= s.open);
}

fn routed(s: &mut State, id: FiringId, outcome: Outcome, firing: &FiringView, o: &mut Out) {
    let Some(tolerates_failure) = s
        .live
        .graph()
        .nodes
        .get(firing.node.as_usize())
        .map(|node| node.tolerates_failure)
    else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let status = outcome.status;
    let checkpoint_failed = outcome.class.as_deref() == Some("checkpoint");
    record_final(s, id, firing, &outcome);
    if status.failed() && !tolerates_failure {
        s.untolerated = true;
    }
    if let Some(item) = s.firing_mut(id) {
        item.outcome = Some(outcome);
    }
    if firing.stage == Stage::Running {
        s.running = s.running.saturating_sub(1);
    }
    let mut errors = Vec::new();
    let proposals = if checkpoint_failed {
        Vec::new()
    } else {
        match choose::propose(s, id, &mut errors) {
            Ok(proposals) => proposals,
            Err(kind) => {
                s.error(kind, o);
                Vec::new()
            }
        }
    };
    for kind in errors {
        s.error(kind, o);
    }
    if let Some(item) = s.firing_mut(id) {
        item.groups = proposals.to_owned();
        item.stage = Stage::Routing;
    }
    assert!(
        s.firing(id)
            .is_some_and(|item| item.stage == Stage::Routing)
    );
    assert!(node_known(s, firing.node));
    assert!(s.running <= s.open);
    s.pending_routes = s.pending_routes.saturating_add(1);
    let restart_allowed = s.execution.saturating_add(1) < s.max_executions;
    o.commands.push(Command::Resolve {
        firing: id,
        attempt: firing.attempt,
        groups: proposals,
        restart_allowed,
    });
    if status.failed() && !tolerates_failure {
        fan::failed(s, firing.node, o);
    }
}

fn record_final(s: &mut State, id: FiringId, firing: &FiringView, outcome: &Outcome) {
    assert!(s.firing(id).is_some());
    s.completed.push(id);
    record_kv(s, outcome);
    let Some(slot) = s.slots.get_mut(firing.node.as_usize()) else {
        assert!(s.slots.get(firing.node.as_usize()).is_none());
        return;
    };
    slot.result = Some(NodeResult {
        status: outcome.status,
        output: Rc::clone(&outcome.output),
        generation: firing.generation,
        attempts: firing.attempt,
    });
    slot.last_final = Some(id);
    assert!(slot.result.is_some());
    assert!(slot.last_final == Some(id));
}

fn record_kv(s: &mut State, outcome: &Outcome) {
    if outcome.kv.is_empty() {
        return;
    }
    let total = outcome.kv.len();
    let mut stored = 0_usize;
    let mut visited = 0_usize;
    for (key, value) in &outcome.kv {
        visited = visited.saturating_add(1);
        if s.kv.insert(key.to_owned(), value.to_owned()).is_none() {
            stored = stored.saturating_add(1);
        }
    }
    assert!(visited == total);
    assert!(stored <= total);
    assert!(!outcome.kv.is_empty());
}
