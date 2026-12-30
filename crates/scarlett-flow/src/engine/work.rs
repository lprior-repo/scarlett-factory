use super::*;
use std::rc::Rc;

fn valid(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) -> bool {
    let Some(firing) = s.firing(id) else {
        s.error(ErrorKind::UnknownFiring, o);
        return false;
    };
    if firing.attempt != attempt {
        s.error(ErrorKind::WrongAttempt, o);
        return false;
    }
    true
}

pub(super) fn started(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) {
    if !valid(s, id, attempt, o) {
        return;
    }
    let Some(firing) = s.firing(id) else {
        return;
    };
    if firing.stage != Stage::Running {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    if firing.started {
        return;
    }
    if let Some(firing) = s.firing_mut(id) {
        firing.started = true;
    }
}

pub(super) fn finished(s: &mut State, id: FiringId, attempt: u32, outcome: Outcome, o: &mut Out) {
    if let Some(firing) = s.firing(id) {
        if attempt == 0 && firing.attempt != 0 {
            return;
        }
    }
    if !valid(s, id, attempt, o) {
        return;
    }
    let Some((stage, killed, cancelled, restarting, node_id)) = s
        .firing(id)
        .map(|f| (f.stage, f.killed, f.cancelled, s.restart.is_some(), f.node))
    else {
        return;
    };
    if stage == Stage::Waiting {
        s.error(ErrorKind::UnexpectedRetry, o);
        return;
    }
    if stage != Stage::Running {
        s.error(ErrorKind::AfterFinish, o);
        return;
    }
    if killed || restarting {
        complete(s, id, outcome, o);
        return;
    }
    let mut outcome = outcome;
    if let Some(request) = outcome.splice.take() {
        if outcome.status.success() && splice::install(s, id, request).is_err() {
            outcome = Outcome::new(Status::Failure, Value::Null);
            outcome.class = Some("invalid_splice".to_owned());
        }
    }
    let Some(node) = s.live.graph().nodes.get(node_id.as_usize()) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let retry_delay = retry::delay(&node.retry, &outcome, attempt);
    if let Some(delay_ms) = retry_delay {
        if cancelled {
            complete(s, id, outcome, o);
            return;
        }
        if let Some(firing) = s.firing_mut(id) {
            firing.stage = Stage::Waiting;
            firing.outcome = Some(outcome);
            firing.late_timer = Some(attempt);
        }
        s.running = s.running.saturating_sub(1);
        o.commands.push(Command::Retry {
            firing: id,
            attempt,
            delay_ms,
        });
        return;
    }
    let exhausted = attempt >= node.retry.attempts;
    let mut final_outcome = outcome;
    if !cancelled
        && retry::eligible(&node.retry, &final_outcome)
        && exhausted
        && node.retry.accept_partial
    {
        final_outcome = Outcome {
            status: Status::PartialSuccess,
            output: Rc::clone(&final_outcome.output),
            class: final_outcome.class.as_ref().map(String::from),
            kv: final_outcome.kv.iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect(),
            message: final_outcome.message.as_ref().map(String::from),
            metrics: final_outcome.metrics.to_owned(),
            original: Some(Box::new(final_outcome)),
            splice: None,
        };
    }
    complete(s, id, final_outcome, o);
}

pub(super) fn elapsed(s: &mut State, id: FiringId, attempt: u32, o: &mut Out) {
    let Some((timer, stage, current_attempt, killed)) = s
        .firing(id)
        .map(|f| (f.late_timer, f.stage, f.attempt, f.killed))
    else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    if timer != Some(attempt) || stage != Stage::Waiting {
        if killed && stage == Stage::Done {
            s.error(ErrorKind::UnknownFiring, o);
        } else if current_attempt > attempt && matches!(stage, Stage::Admitting | Stage::Running) {
            s.error(ErrorKind::UnexpectedRetry, o);
        } else if attempt > current_attempt {
            s.error(ErrorKind::UnexpectedRetry, o);
        } else if current_attempt != attempt {
            s.error(ErrorKind::WrongAttempt, o);
        } else {
            s.error(ErrorKind::AfterFinish, o);
        }
        return;
    }
    if let Some(firing) = s.firing_mut(id) {
        firing.late_timer = None;
    }
    let Some(node_id) = s.firing(id).map(|f| f.node) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let next = attempt.saturating_add(1);
    let prepared = match s.firing(id) {
        Some(firing) => env::prepare(s, node_id, firing.generation, &firing.inputs, next),
        None => {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        }
    };
    let config = match prepared {
        Ok(Some(value)) => value,
        Ok(None) => {
            complete(s, id, Outcome::new(Status::Skipped, Value::Null), o);
            return;
        }
        Err(kind) => {
            s.error(kind, o);
            complete(s, id, Outcome::new(Status::Failure, Value::Null), o);
            return;
        }
    };
    if let Some(firing) = s.firing_mut(id) {
        firing.attempt = next;
        firing.stage = Stage::Admitting;
        firing.started = false;
        firing.outcome = None;
        firing.config = Rc::new(config);
    }
    o.commands.push(Command::Admit {
        firing: Some(id),
        attempt: next,
    });
}

pub(super) fn complete(s: &mut State, id: FiringId, outcome: Outcome, o: &mut Out) {
    let Some((stage, killed, restarting, node_id, generation, attempt)) = s.firing(id).map(|f| {
        (
            f.stage,
            f.killed,
            s.restart.is_some(),
            f.node,
            f.generation,
            f.attempt,
        )
    }) else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    if stage == Stage::Done {
        return;
    }
    if !s.root_cancel && !s.root_kill && !s.errors.is_empty() {
        s.status = RunStatus::Failed;
    }
    if killed || restarting {
        if s.live.graph().nodes.get(node_id.as_usize()).is_none() {
            s.error(ErrorKind::UnknownFiring, o);
            return;
        }
        record_final(s, id, node_id, generation, attempt, &outcome);
        if let Some(firing) = s.firing_mut(id) {
            firing.outcome = Some(outcome);
        }
        state::close(s, id);
        return;
    }
    let Some(tolerates_failure) = s
        .live
        .graph()
        .nodes
        .get(node_id.as_usize())
        .map(|n| n.tolerates_failure)
    else {
        s.error(ErrorKind::UnknownFiring, o);
        return;
    };
    let status = outcome.status;
    record_final(s, id, node_id, generation, attempt, &outcome);
    if status.failed() && !tolerates_failure {
        s.untolerated = true;
    }
    if let Some(firing) = s.firing_mut(id) {
        firing.outcome = Some(outcome);
    }
    if stage == Stage::Running {
        s.running = s.running.saturating_sub(1);
    }
    let mut errors = Vec::new();
    let proposals = choose::propose(s, id, &mut errors).unwrap_or_else(|kind| {
        s.error(kind, o);
        Vec::new()
    });
    for kind in errors {
        s.error(kind, o);
    }
    if let Some(firing) = s.firing_mut(id) {
        firing.groups = proposals
            .iter()
            .map(|proposal| super::protocol::Proposal {
                group: proposal.group,
                tier: proposal.tier,
                rule: proposal.rule,
                candidates: proposal
                    .candidates
                    .iter()
                    .map(|candidate| super::protocol::Candidate {
                        edge: candidate.edge,
                        weight: candidate.weight,
                        target: candidate.target,
                        rank: candidate.rank,
                        restart: candidate.restart,
                    })
                    .collect(),
            })
            .collect();
        firing.stage = Stage::Routing;
    }
    s.pending_routes = s.pending_routes.saturating_add(1);
    let restart_allowed = s.execution.saturating_add(1) < s.max_executions;
    o.commands.push(Command::Resolve {
        firing: id,
        attempt,
        groups: proposals,
        restart_allowed,
    });
    if status.failed() && !tolerates_failure {
        fan::failed(s, node_id, o);
    }
}

fn record_final(
    s: &mut State,
    id: FiringId,
    node_id: NodeId,
    generation: u32,
    attempt: u32,
    outcome: &Outcome,
) {
    s.completed.push(id);
    if !outcome.kv.is_empty() {
        for (key, value) in &outcome.kv {
            s.kv.insert(key.to_owned(), value.to_owned());
        }
    }
    if let Some(slot) = s.slots.get_mut(node_id.as_usize()) {
        slot.result = Some(NodeResult {
            status: outcome.status,
            output: Rc::clone(&outcome.output),
            generation,
            attempts: attempt,
        });
        slot.last_final = Some(id);
    }
}
