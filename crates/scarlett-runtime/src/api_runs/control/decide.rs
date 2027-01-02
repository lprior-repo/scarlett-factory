use super::checks::validate_answer;
use super::{
    Acknowledgement, Actor, Answer, Applied, Command, ControlChannel, ControlError, ControlKind,
    ControlOutcome, ForkOrigin, ForkTarget, Lineage, QuestionId, ResultKind, Run, RunId, Status,
    Timeline, TimelineEntry, require_user,
};

fn conflict(detail: impl Into<String>) -> ControlError {
    ControlError::Conflict {
        detail: detail.into(),
        code: None,
    }
}

fn coded_conflict(detail: impl Into<String>, code: &'static str) -> ControlError {
    ControlError::Conflict {
        detail: detail.into(),
        code: Some(code),
    }
}

fn archived(run: &Run) -> Result<(), ControlError> {
    if run.archived {
        Err(conflict(format!(
            "run {} is archived; run `run_api unarchive {}` to restore it and try again",
            run.id, run.id
        )))
    } else {
        Ok(())
    }
}

fn ensure_pending_control(run: &Run) -> Result<(), ControlError> {
    if run.pending_control.is_some() {
        Err(conflict("Run control request is already pending."))
    } else {
        Ok(())
    }
}

fn completed(run: Run) -> Applied {
    Applied {
        run,
        inserted: None,
        result: ResultKind::Completed,
    }
}

fn cancel(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    if run.status.is_terminal() {
        return Err(conflict("Run is already terminal and cannot be cancelled."));
    }
    if run.pending_control == Some(ControlKind::Cancel) {
        return Ok(Applied {
            run: run.clone(),
            inserted: None,
            result: ResultKind::Accepted,
        });
    }
    if run.status == Status::Removing {
        return Err(conflict("Run is not cancellable."));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    let accepted = !matches!(
        run.status,
        Status::Submitted | Status::PendingApproval | Status::Runnable
    );
    if accepted {
        next.pending_control = Some(ControlKind::Cancel);
    } else {
        next.status = Status::Failed {
            reason: Some("cancelled".to_owned()),
        };
        next.failure_reason = Some("cancelled".to_owned());
        next.channel = ControlChannel::None;
    }
    Ok(Applied {
        run: next,
        inserted: None,
        result: if accepted {
            ResultKind::Accepted
        } else {
            ResultKind::Completed
        },
    })
}

fn approval_required(run: &Run, actor: &Actor) -> bool {
    matches!(actor, Actor::Worker { run_id, .. } if run.parent_id.as_ref() == Some(run_id))
}

fn start(run: &Run, actor: &Actor, resume: bool) -> Result<Applied, ControlError> {
    archived(run)?;
    if run.status.is_active() {
        let detail = if resume {
            "an engine process is still running for this run — cannot resume"
        } else if matches!(run.status, Status::PendingApproval | Status::Runnable) {
            "start has already been requested for this run"
        } else {
            "an engine process is still running for this run — cannot start"
        };
        return Err(conflict(detail));
    }
    if resume {
        if run.status.is_terminal() {
            return Err(conflict(format!(
                "cannot resume run: status is {}",
                run.status
            )));
        }
        if run.timeline.entries.is_empty() {
            return Err(conflict("no checkpoint to resume from"));
        }
    } else if !matches!(run.status, Status::Submitted) {
        return Err(conflict(format!(
            "cannot start run: status is {}, expected submitted",
            run.status
        )));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = if !resume && approval_required(run, actor) {
        Status::PendingApproval
    } else {
        Status::Runnable
    };
    next.pending_control = None;
    Ok(completed(next))
}

fn approve(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    if !matches!(run.status, Status::PendingApproval) {
        return Err(conflict("Run is not pending approval."));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = Status::Runnable;
    next.pending_control = None;
    Ok(completed(next))
}

fn deny(run: &Run, reason: Option<&str>) -> Result<Applied, ControlError> {
    archived(run)?;
    if !matches!(run.status, Status::PendingApproval) {
        return Err(conflict("Run is not pending approval."));
    }
    let message = super::denial_reason(reason)?;
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = Status::Failed {
        reason: Some("approval_denied".to_owned()),
    };
    next.failure_reason = Some(message);
    next.pending_control = None;
    next.channel = ControlChannel::None;
    Ok(completed(next))
}

fn pause(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    match run.status {
        Status::Running if run.channel == ControlChannel::None => {
            return Err(conflict("Run worker is not available."));
        }
        Status::Running | Status::Blocked => {}
        _ => return Err(conflict("Run is not pausable.")),
    }
    ensure_pending_control(run)?;
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = Status::Paused {
        prior: Box::new(run.status.clone()),
    };
    next.pending_control = None;
    Ok(completed(next))
}

fn unpause(run: &Run) -> Result<Applied, ControlError> {
    archived(run)?;
    let Status::Paused { prior } = &run.status else {
        return Err(conflict("Run is not paused."));
    };
    ensure_pending_control(run)?;
    if matches!(prior.as_ref(), Status::Running) && run.channel == ControlChannel::None {
        return Err(conflict("Run worker is not available."));
    }
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.status = prior.as_ref().clone();
    next.pending_control = None;
    Ok(completed(next))
}

fn control(run: &Run, stage: Option<&str>, interrupt: bool) -> Result<Applied, ControlError> {
    archived(run)?;
    let code = if interrupt {
        "run_not_interruptible"
    } else {
        "run_not_steerable"
    };
    let noun = if interrupt { "interrupt" } else { "steer" };
    match &run.status {
        Status::Blocked if !interrupt => {
            return Err(coded_conflict(
                "Run is blocked on a question; use the interview-answer endpoint instead.",
                "use_answer_endpoint",
            ));
        }
        Status::Running | Status::Blocked => {}
        Status::Removing | Status::Failed { .. } | Status::Succeeded | Status::Dead => {
            return Err(coded_conflict(
                format!("Run no longer accepts a {noun}."),
                code,
            ));
        }
        _ => return Err(coded_conflict("Run is not currently running.", code)),
    }
    let ControlChannel::Available {
        steerable,
        live_turn,
    } = run.channel
    else {
        return Err(ControlError::Unavailable {
            detail: "Run has no live worker control channel.".to_owned(),
            code: Some("worker_control_unavailable"),
        });
    };
    if !steerable {
        return Err(coded_conflict(
            "All currently running agent stages use a non-steerable backend.",
            "agent_not_steerable",
        ));
    }
    if interrupt && !live_turn {
        return Err(coded_conflict(
            "Run has no live turn to interrupt.",
            "no_live_turn",
        ));
    }
    let outcome = if !interrupt && !live_turn {
        ControlOutcome::Pending
    } else {
        ControlOutcome::Delivered
    };
    Ok(Applied {
        run: run.clone(),
        inserted: None,
        result: ResultKind::Control(Acknowledgement {
            outcome,
            stage: if outcome == ControlOutcome::Pending {
                None
            } else {
                stage.map(str::to_owned)
            },
        }),
    })
}

fn answer(run: &Run, question_id: &QuestionId, answer: &Answer) -> Result<Applied, ControlError> {
    archived(run)?;
    let question = run
        .questions
        .iter()
        .find(|question| &question.id == question_id)
        .ok_or_else(|| conflict("Question no longer exists or was already answered."))?;
    validate_answer(question, answer)?;
    let mut next = run.clone();
    next.revision = next.revision.saturating_add(1);
    next.questions
        .retain(|question| &question.id != question_id);
    Ok(Applied {
        run: next,
        inserted: None,
        result: ResultKind::Answered,
    })
}

fn ensure_retryable(run: &Run, verb: &str) -> Result<(), ControlError> {
    archived(run)?;
    if run.status.is_terminal() {
        Ok(())
    } else {
        Err(conflict(format!(
            "run {} must be terminal (succeeded, failed, or dead) to {verb}; current status is {}",
            run.id, run.status
        )))
    }
}

fn retry(run: &Run, new_id: &RunId) -> Result<Applied, ControlError> {
    ensure_retryable(run, "retry")?;
    if run.id == *new_id {
        return Err(ControlError::Invalid {
            detail: "new run id must differ from source run id".to_owned(),
        });
    }
    let mut inserted = Run::new(new_id.clone(), Status::Runnable);
    inserted.title = run.title.clone();
    inserted.parent_id = run.parent_id.clone();
    inserted.checkpoint_push = run.checkpoint_push;
    inserted.retried_from = Some(run.id.clone());
    Ok(Applied {
        run: run.clone(),
        inserted: Some(inserted),
        result: ResultKind::Completed,
    })
}

fn resolve_target<'a>(
    timeline: &'a Timeline,
    target: Option<&ForkTarget>,
) -> Result<&'a TimelineEntry, ControlError> {
    let invalid = |detail: String| ControlError::Invalid { detail };
    let entries = &timeline.entries;
    match target {
        None => entries
            .last()
            .ok_or_else(|| invalid("the run has no checkpoint to fork at".to_owned())),
        Some(ForkTarget::Ordinal(ordinal)) => entries
            .iter()
            .find(|entry| entry.ordinal == *ordinal)
            .ok_or_else(|| {
                invalid(format!(
                    "ordinal @{ordinal} out of range (max @{})",
                    entries.len()
                ))
            }),
        Some(ForkTarget::LatestVisit(name)) => entries
            .iter()
            .rev()
            .find(|entry| &entry.node_name == name)
            .ok_or_else(|| invalid(format!("no checkpoint found for node '{name}'"))),
        Some(ForkTarget::SpecificVisit(name, visit)) => entries
            .iter()
            .find(|entry| &entry.node_name == name && entry.visit == *visit)
            .ok_or_else(|| invalid(format!("no visit {visit} found for node '{name}'"))),
    }
}

fn fork_like(
    run: &Run,
    new_id: &RunId,
    target: Option<&ForkTarget>,
    rewind: bool,
) -> Result<Applied, ControlError> {
    if rewind {
        ensure_retryable(run, "rewind")?;
    } else {
        archived(run)?;
    }
    if run.id == *new_id {
        return Err(ControlError::Invalid {
            detail: "new run id must differ from source run id".to_owned(),
        });
    }
    if !run.checkpoint_push {
        return Err(ControlError::Invalid {
            detail: "forking requires a GitHub-backed run with checkpoint pushes enabled"
                .to_owned(),
        });
    }
    let entry = resolve_target(&run.timeline, target)?;
    let checkpoint_sha = entry
        .run_commit_sha
        .clone()
        .ok_or_else(|| ControlError::Invalid {
            detail: format!(
                "checkpoint @{} has no git_commit_sha; cannot fork",
                entry.ordinal
            ),
        })?;
    let mut inserted = Run::new(new_id.clone(), Status::Runnable);
    inserted.title = run.title.clone();
    inserted.parent_id = run.parent_id.clone();
    inserted.checkpoint_push = run.checkpoint_push;
    inserted.timeline.entries = run
        .timeline
        .entries
        .iter()
        .take(
            usize::try_from(entry.ordinal).map_err(|_| ControlError::Invalid {
                detail: "checkpoint ordinal is too large".to_owned(),
            })?,
        )
        .cloned()
        .collect();
    inserted.timeline.forked_from = Some(ForkOrigin {
        source_run_id: run.id.clone(),
        execution: entry.execution,
        firing: entry.firing,
        rerun_last: false,
    });
    let lineage = Lineage {
        source_run_id: run.id.clone(),
        new_run_id: new_id.clone(),
        target: format!("@{}", entry.ordinal),
        checkpoint_sha,
        execution: entry.execution,
        firing: entry.firing,
        rerun_last: false,
        archived: rewind.then_some(true),
        archive_error: None,
    };
    let mut source = run.clone();
    if rewind {
        source.revision = source.revision.saturating_add(1);
        source.archived = true;
        source.superseded_by = Some(new_id.clone());
        source.channel = ControlChannel::None;
    }
    Ok(Applied {
        run: source,
        inserted: Some(inserted),
        result: ResultKind::Lineage(lineage),
    })
}

pub fn transition(
    run: &Run,
    actor: &Actor,
    command: &Command,
    expected_revision: Option<u64>,
) -> Result<Applied, ControlError> {
    if let Some(expected) = expected_revision {
        if run.revision != expected {
            return Err(ControlError::RevisionConflict);
        }
    }
    if command.user_only() {
        require_user(actor)?;
    }
    if let Actor::Worker {
        run_id,
        run_tools: false,
    } = actor
    {
        let own_run = run_id == &run.id;
        let start_child = matches!(command, Command::Start { resume: false })
            && run.parent_id.as_ref() == Some(run_id);
        if !own_run && !start_child {
            return Err(ControlError::NotFound);
        }
    }
    match command {
        Command::Cancel => cancel(run),
        Command::Start { resume } => start(run, actor, *resume),
        Command::Approve => approve(run),
        Command::Deny { reason } => deny(run, reason.as_deref()),
        Command::Pause => pause(run),
        Command::Unpause => unpause(run),
        Command::Steer {
            stage, interrupt, ..
        } => control(run, stage.as_deref(), *interrupt),
        Command::Interrupt { stage, .. } => control(run, stage.as_deref(), true),
        Command::Answer {
            question,
            answer: value,
        } => answer(run, question, value),
        Command::Retry { new_id } => retry(run, new_id),
        Command::Fork { new_id, target } => fork_like(run, new_id, target.as_ref(), false),
        Command::Rewind { new_id, target } => fork_like(run, new_id, target.as_ref(), true),
    }
}
