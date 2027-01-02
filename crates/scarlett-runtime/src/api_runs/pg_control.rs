use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;

use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use scarlett_flow::question::QuestionKind;

use super::control::{
    Actor, Answer, Applied, Command, ControlChannel, ControlError, ControlKind, ControlStore,
    InterviewOption, Question, QuestionId, QuestionType, ResultKind, Run, RunId, Scope, Status,
    Timeline, TimelineEntry,
};
use super::pg_signal::{LiveChannel, live_channel};
use super::{ApiRunError, ulid_to_uuid, uuid_to_ulid};
use crate::flow::owner::{self, Discarded, HoldChange, HoldReason, SignalKind, SignalMode};
use crate::flow::store::types::StepKey;

#[derive(Clone)]
pub struct PgControlStore {
    pool: PgPool,
}

impl PgControlStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

pub(super) fn store_error(error: impl std::fmt::Display) -> ControlError {
    ControlError::Store(error.to_string())
}

fn api_error(error: ApiRunError) -> ControlError {
    match error {
        ApiRunError::NotFound => ControlError::NotFound,
        ApiRunError::Conflict | ApiRunError::Active | ApiRunError::HasChildren => {
            ControlError::RevisionConflict
        }
        other => store_error(other),
    }
}

fn conflict(detail: impl Into<String>) -> ControlError {
    ControlError::Conflict {
        detail: detail.into(),
        code: None,
    }
}

fn unsupported(operation: &str) -> ControlError {
    ControlError::Unsupported {
        detail: format!("{operation} is not supported by the flow engine."),
        code: Some("engine_operation_unsupported"),
    }
}

pub(super) fn coded_conflict(detail: impl Into<String>, code: &'static str) -> ControlError {
    ControlError::Conflict {
        detail: detail.into(),
        code: Some(code),
    }
}

fn ensure_controllable(run: &Run, interrupt: bool) -> Result<(), ControlError> {
    unarchived(run)?;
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
            let detail = format!("Run no longer accepts a {noun}.");
            return Err(if interrupt {
                coded_conflict(detail, code)
            } else {
                super::control::SteerError::Finished.conflict(detail)
            });
        }
        _ => return Err(coded_conflict("Run is not currently running.", code)),
    }
    Ok(())
}

fn decode_id(id: &RunId) -> Result<Uuid, ControlError> {
    let ulid = ulid::Ulid::from_str(id.as_str()).map_err(|_| ControlError::InvalidRunId)?;
    Ok(ulid_to_uuid(ulid))
}

fn encode_id(id: Uuid) -> Result<RunId, ControlError> {
    RunId::from_str(&uuid_to_ulid(id).to_string())
}

fn question_id(key: StepKey) -> Result<QuestionId, ControlError> {
    QuestionId::from_str(&format!(
        "q-{}-{}-{}",
        key.execution, key.firing, key.attempt
    ))
}

fn question_key(id: &QuestionId) -> Result<(i32, i64, i32), ControlError> {
    let mut parts = id.as_str().split('-');
    let parsed = match (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        (Some("q"), Some(execution), Some(firing), Some(attempt), None) => {
            match (execution.parse(), firing.parse(), attempt.parse()) {
                (Ok(execution), Ok(firing), Ok(attempt)) => (execution, firing, attempt),
                _ => return Err(ControlError::InvalidRunId),
            }
        }
        _ => return Err(ControlError::InvalidRunId),
    };
    if parsed.0 < 0 || parsed.1 < 0 || parsed.2 < 0 {
        return Err(ControlError::InvalidRunId);
    }
    Ok(parsed)
}

fn projected_status(snapshot: &owner::ControlSnapshot) -> Result<Status, ControlError> {
    let status = match snapshot.status.as_str() {
        "success" => Status::Succeeded,
        "failed" => {
            let denial = snapshot.result.as_deref().and_then(|bytes| {
                let result = crate::flow::store::codec::unpack(bytes).ok()?;
                let value: Value = serde_json::from_str(&result).ok()?;
                (value.get("reason")?.as_str()? == "approval_denied").then(|| value)
            });
            Status::Failed {
                reason: Some(
                    denial
                        .as_ref()
                        .map(|_| "approval_denied".to_owned())
                        .unwrap_or_else(|| "workflow_error".to_owned()),
                ),
            }
        }
        "cancelled" => Status::Failed {
            reason: Some("cancelled".to_owned()),
        },
        "stalled" => Status::Failed {
            reason: Some("run_inactivity_timeout".to_owned()),
        },
        "halted" => Status::Failed {
            reason: Some("terminated".to_owned()),
        },
        "running" | "waiting-budget" if snapshot.holds.contains(&HoldReason::Paused) => {
            let prior = if snapshot.holds.contains(&HoldReason::Submitted) {
                Status::Submitted
            } else if snapshot.status == "waiting-budget" {
                Status::WaitingBudget
            } else if snapshot.execution == 0 && snapshot.next_seq == 0 {
                Status::Runnable
            } else if snapshot.questions.is_empty() {
                Status::Running
            } else {
                Status::Blocked
            };
            Status::Paused { prior: Box::new(prior) }
        }
        "running" | "waiting-budget" if snapshot.holds.contains(&HoldReason::Approval) => {
            Status::PendingApproval
        }
        "running" | "waiting-budget" if snapshot.holds.contains(&HoldReason::Submitted) => {
            Status::Submitted
        }
        "waiting-budget" => Status::WaitingBudget,
        "running" if !snapshot.questions.is_empty() => Status::Blocked,
        "running" if snapshot.execution == 0 && snapshot.next_seq == 0 => Status::Runnable,
        "running" => Status::Running,
        other => return Err(store_error(format!("unknown flow status {other}"))),
    };
    Ok(status)
}

fn api_question_type(kind: QuestionKind) -> QuestionType {
    match kind {
        QuestionKind::Freeform => QuestionType::Freeform,
        QuestionKind::YesNo => QuestionType::YesNo,
        QuestionKind::Confirmation => QuestionType::Confirmation,
        QuestionKind::MultipleChoice => QuestionType::MultipleChoice,
        QuestionKind::MultiSelect => QuestionType::MultiSelect,
    }
}

fn project(
    metadata: super::store::ControlRun,
    snapshot: owner::ControlSnapshot,
    channel: LiveChannel,
    id: &RunId,
) -> Result<Run, ControlError> {
    let status = projected_status(&snapshot)?;
    let failure_reason = match &status {
        Status::Failed { reason } if reason.as_deref() == Some("approval_denied") => snapshot
            .result
            .as_deref()
            .and_then(|bytes| crate::flow::store::codec::unpack(bytes).ok())
            .and_then(|result| serde_json::from_str::<Value>(&result).ok())
            .and_then(|value| value.get("message")?.as_str().map(str::to_owned))
            .or_else(|| reason.clone()),
        Status::Failed { reason } => reason.clone(),
        _ => None,
    };
    let questions = snapshot
        .questions
        .iter()
        .map(|question| {
            let spec = &question.spec;
            Ok(Question {
                id: question_id(question.key)?,
                text: question.text.clone(),
                stage: question.node.clone(),
                question_type: api_question_type(spec.kind),
                options: spec
                    .options
                    .iter()
                    .map(|option| InterviewOption {
                        key: option.key.clone(),
                        label: option.label.clone(),
                        description: option.description.clone(),
                        preview: None,
                    })
                    .collect(),
                allow_freeform: spec.allow_freeform,
                default_answer: spec.default.clone(),
                timeout_seconds: question.timeout_seconds,
                context_display: None,
            })
        })
        .collect::<Result<Vec<_>, ControlError>>()?;
    let control_channel = if channel.worker && matches!(status, Status::Running | Status::Blocked) {
        ControlChannel::Available {
            steerable: channel.steerable,
            live_turn: channel.live_turn,
        }
    } else {
        ControlChannel::None
    };
    Ok(Run {
        id: id.clone(),
        title: metadata.run.title,
        parent_id: metadata.run.parent.map(encode_id).transpose()?,
        status,
        archived: metadata.run.archived_at.is_some(),
        pending_control: pending_control(&snapshot),
        revision: u64::try_from(snapshot.next_seq.max(0)).unwrap_or(u64::MAX),
        channel: control_channel,
        checkpoint_push: false,
        questions,
        timeline: Timeline::default(),
        retried_from: metadata.retried_from.map(encode_id).transpose()?,
        superseded_by: metadata.superseded_by.map(encode_id).transpose()?,
        failure_reason,
    })
}

fn pending_control(snapshot: &owner::ControlSnapshot) -> Option<ControlKind> {
    if !matches!(snapshot.status.as_str(), "running" | "waiting-budget") {
        return None;
    }
    if snapshot.cancel_pending {
        return Some(ControlKind::Cancel);
    }
    match snapshot.control_pending.as_deref() {
        Some("pause") => Some(ControlKind::Pause),
        Some("unpause") => Some(ControlKind::Unpause),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_wait_preserves_holds_and_pending_cancellation() {
        let mut snapshot = owner::ControlSnapshot {
            status: "waiting-budget".to_owned(),
            execution: 0,
            next_seq: 0,
            result: None,
            holds: Vec::new(),
            questions: Vec::new(),
            cancel_pending: true,
            control_pending: None,
        };
        let status = projected_status(&snapshot).unwrap();
        assert_eq!(status.kind(), "waiting-budget");
        assert!(!status.is_terminal());
        assert_eq!(pending_control(&snapshot), Some(ControlKind::Cancel));
        snapshot.holds.push(HoldReason::Paused);
        assert_eq!(
            projected_status(&snapshot).unwrap(),
            Status::Paused { prior: Box::new(Status::WaitingBudget) }
        );
        snapshot.holds = vec![HoldReason::Approval];
        assert_eq!(projected_status(&snapshot).unwrap(), Status::PendingApproval);
        snapshot.holds = vec![HoldReason::Submitted];
        assert_eq!(projected_status(&snapshot).unwrap(), Status::Submitted);
    }
}

async fn get_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
) -> Result<Run, ControlError> {
    let run_id = decode_id(id)?;
    let metadata = super::store::get_control_in(&mut **tx, scope, run_id)
        .await
        .map_err(api_error)?;
    let snapshot = owner::control_snapshot_in(tx, scope.project(), run_id)
        .await
        .map_err(store_error)?
        .ok_or(ControlError::NotFound)?;
    let channel = live_channel(tx, scope.project(), run_id).await?;
    project(metadata, snapshot, channel, id)
}

fn completed(run: Run) -> Applied {
    Applied {
        run,
        inserted: None,
        result: ResultKind::Completed,
    }
}

fn unarchived(run: &Run) -> Result<(), ControlError> {
    if run.archived {
        Err(conflict(format!(
            "run {} is archived; unarchive it before applying control",
            run.id
        )))
    } else {
        Ok(())
    }
}

fn authorize(run: &Run, actor: &Actor, command: &Command) -> Result<(), ControlError> {
    if command.user_only() {
        if !matches!(actor, Actor::User(_)) {
            return Err(ControlError::UserRequired);
        }
        return Ok(());
    }
    let Actor::Worker { run_id, run_tools } = actor else {
        return Ok(());
    };
    if *run_tools {
        return Ok(());
    }
    let own = run.id == *run_id;
    let start_child = matches!(command, Command::Start { resume: false })
        && run.parent_id.as_ref() == Some(run_id);
    if own || start_child {
        Ok(())
    } else {
        Err(ControlError::NotFound)
    }
}

fn hold_result(change: HoldChange) -> Result<(), ControlError> {
    match change {
        HoldChange::Changed => Ok(()),
        HoldChange::Unchanged => Err(ControlError::RevisionConflict),
        HoldChange::Missing => Err(ControlError::NotFound),
        HoldChange::Ended => Err(conflict("Run is already terminal.")),
    }
}

async fn cancel(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
) -> Result<Applied, ControlError> {
    let run = get_in(tx, scope, id).await?;
    unarchived(&run)?;
    if matches!(&run.status, Status::Failed { reason: Some(reason) } if reason == "cancelled") {
        return Ok(completed(run));
    }
    if run.status.is_terminal() {
        return Err(conflict("Run is already terminal and cannot be cancelled."));
    }
    if run.pending_control == Some(ControlKind::Cancel) {
        return Ok(Applied {
            run,
            inserted: None,
            result: ResultKind::Accepted,
        });
    }
    let run_id = decode_id(id)?;
    let snapshot = owner::control_snapshot_in(tx, scope.project(), run_id)
        .await
        .map_err(store_error)?
        .ok_or(ControlError::NotFound)?;
    if snapshot.execution == 0 && snapshot.next_seq == 0 {
        match owner::discard_api(tx, scope.project(), run_id)
            .await
            .map_err(store_error)?
        {
            Discarded::Discarded => {}
            Discarded::Ended => {
                return Err(conflict("Run is already terminal and cannot be cancelled."));
            }
            Discarded::Released | Discarded::Started => {
                return Err(ControlError::RevisionConflict);
            }
            Discarded::Missing => return Err(ControlError::NotFound),
        }
        return Ok(completed(get_in(tx, scope, id).await?));
    }
    let execution = i32::try_from(snapshot.execution)
        .map_err(|_| conflict("run execution cannot be represented by the control fence"))?;
    let accepted = owner::cancel_execution_in(tx, scope.project(), run_id, execution)
        .await
        .map_err(store_error)?;
    if !accepted {
        return Err(ControlError::RevisionConflict);
    }
    let mut applied = completed(get_in(tx, scope, id).await?);
    applied.run.pending_control = Some(ControlKind::Cancel);
    applied.result = ResultKind::Accepted;
    Ok(applied)
}

async fn signal(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    run: Run,
    actor: &Actor,
    kind: SignalKind,
    stage: Option<&str>,
    text: Option<String>,
    mode: SignalMode,
) -> Result<Applied, ControlError> {
    ensure_controllable(&run, kind == SignalKind::Interrupt)?;
    if run.channel == ControlChannel::None {
        return Err(ControlError::Unavailable {
            detail: "Run has no live worker control channel.".to_owned(),
            code: Some("worker_control_unavailable"),
        });
    }
    let run_id = decode_id(id)?;
    let ack =
        super::pg_signal::record(tx, scope.project(), run_id, kind, stage, text, mode, actor).await?;
    let mut applied = completed(run);
    applied.result = ResultKind::Control(ack);
    Ok(applied)
}

async fn request_pending(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    command: &str,
) -> Result<(), ControlError> {
    let requested = owner::request_control_in(tx, scope.project(), decode_id(id)?, command)
        .await
        .map_err(store_error)?;
    if requested {
        Ok(())
    } else {
        Err(conflict("Run is already terminal."))
    }
}

async fn record_completed_control(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    command: &str,
) -> Result<(), ControlError> {
    sqlx::query(
        "INSERT INTO flow.run_control (run_id, command, requested_at, acknowledged_at)
         SELECT run_id, $3, clock_timestamp(), clock_timestamp() FROM flow.run
         WHERE project_id = $1 AND run_id = $2
         ON CONFLICT (run_id) DO UPDATE SET command = EXCLUDED.command,
         requested_at = EXCLUDED.requested_at, acknowledged_at = EXCLUDED.acknowledged_at",
    )
    .bind(scope.project())
    .bind(decode_id(id)?)
    .bind(command)
    .execute(&mut **tx)
    .await
    .map_err(store_error)?;
    Ok(())
}

async fn completed_unpause(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
) -> Result<bool, ControlError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.run_control c JOIN flow.run r ON r.run_id = c.run_id
         WHERE r.project_id = $1 AND r.run_id = $2 AND c.command = 'unpause'
         AND c.acknowledged_at IS NOT NULL)",
    )
    .bind(scope.project())
    .bind(decode_id(id)?)
    .fetch_one(&mut **tx)
    .await
    .map_err(store_error)
}

async fn start(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
    resume: bool,
) -> Result<Applied, ControlError> {
    if resume {
        let _ = get_in(tx, scope, id).await?;
        return Err(unsupported("Checkpoint resume"));
    }
    let run = get_in(tx, scope, id).await?;
    unarchived(&run)?;
    if run.status != Status::Submitted {
        return Err(conflict(format!(
            "cannot start run: status is {}, expected submitted",
            run.status
        )));
    }
    if matches!(actor, Actor::Worker { run_id, .. } if run.parent_id.as_ref() == Some(run_id)) {
        hold_result(
            owner::hold(tx, scope.project(), decode_id(id)?, HoldReason::Approval)
                .await
                .map_err(store_error)?,
        )?;
    }
    hold_result(
        owner::release(tx, scope.project(), decode_id(id)?, HoldReason::Submitted, actor)
            .await
            .map_err(store_error)?,
    )?;
    Ok(completed(get_in(tx, scope, id).await?))
}

async fn answer_question(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    question_id: &QuestionId,
    answer: &Answer,
    actor: &Actor,
) -> Result<Applied, ControlError> {
    let run = get_in(tx, scope, id).await?;
    unarchived(&run)?;
    let question = run
        .questions
        .iter()
        .find(|question| &question.id == question_id)
        .ok_or_else(|| {
            if matches!(
                &run.status,
                Status::Runnable | Status::Starting | Status::Running | Status::Blocked | Status::WaitingBudget
            ) {
                coded_conflict(
                    "Question is not pending. Refresh the run and retry if this question appears.",
                    "question_not_pending",
                )
            } else {
                conflict("Question no longer exists or was already answered.")
            }
        })?;
    super::control::validate_answer(question, answer)?;
    let value = match answer {
        Answer::Yes => Value::Bool(true),
        Answer::No => Value::Bool(false),
        Answer::Selected(text) | Answer::Text(text) => Value::String(text.clone()),
        Answer::MultiSelected(keys) => serde_json::json!(keys),
        _ => return Err(ControlError::Invalid { detail: "Answer does not match question type.".to_owned() }),
    };
    if serde_json::to_vec(&value).map_err(store_error)?.len() > 4096 {
        return Err(ControlError::Invalid {
            detail: "Answer text must be at most 4096 bytes.".to_owned(),
        });
    }
    let (execution, firing, attempt) = question_key(question_id)?;
    let key = StepKey {
        run_id: decode_id(id)?,
        execution,
        firing,
        attempt,
    };
    let accepted =
        owner::answer_execution_in(tx, scope.project(), key, value, actor)
            .await
            .map_err(|error| match error {
                sqlx::Error::Protocol(detail) if detail == "invalid answer for question type or option" => ControlError::Invalid { detail },
                other => store_error(other),
            })?;
    if !accepted {
        return Err(ControlError::RevisionConflict);
    }
    Ok(Applied {
        run: get_in(tx, scope, id).await?,
        inserted: None,
        result: ResultKind::Answered,
    })
}

async fn retry(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    new_id: &RunId,
    actor: &Actor,
) -> Result<Applied, ControlError> {
    if id == new_id {
        return Err(ControlError::Invalid {
            detail: "new run id must differ from source run id".to_owned(),
        });
    }
    let source_id = decode_id(id)?;
    let inserted_id = decode_id(new_id)?;
    super::store::retry_in(tx, scope, source_id, inserted_id, actor)
        .await
        .map_err(|error| match error {
            ApiRunError::Active => conflict(format!("run {} must be terminal to retry", id)),
            ApiRunError::Conflict => conflict("The new run id conflicts with an existing run."),
            other => api_error(other),
        })?;
    Ok(Applied {
        run: get_in(tx, scope, id).await?,
        inserted: Some(get_in(tx, scope, new_id).await?),
        result: ResultKind::Completed,
    })
}

impl ControlStore for PgControlStore {
    fn get<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Run, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(store_error)?;
            let run = get_in(&mut tx, scope, id).await?;
            tx.commit().await.map_err(store_error)?;
            Ok(run)
        })
    }

    fn apply<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
        actor: &'a Actor,
        command: Command,
        expected_revision: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(store_error)?;
            let result = async {
                let run = get_in(&mut tx, scope, id).await?;
                if let Some(expected) = expected_revision {
                    if run.revision != expected {
                        return Err(ControlError::RevisionConflict);
                    }
                }
                authorize(&run, actor, &command)?;
                match command {
                    Command::Cancel => cancel(&mut tx, scope, id).await,
                    Command::Retry { new_id } => retry(&mut tx, scope, id, &new_id, actor).await,
                    Command::Start { resume } => start(&mut tx, scope, id, actor, resume).await,
                    Command::Approve => {
                        let run = get_in(&mut tx, scope, id).await?;
                        if run.pending_control.is_some() {
                            return Err(conflict("Run control request is already pending."));
                        }
                        if run.status != Status::PendingApproval {
                            return Err(conflict("Run is not pending approval."));
                        }
                        hold_result(
                            owner::release(
                                &mut tx,
                                scope.project(),
                                decode_id(id)?,
                                HoldReason::Approval,
                                actor,
                            )
                            .await
                            .map_err(store_error)?,
                        )?;
                        Ok(completed(get_in(&mut tx, scope, id).await?))
                    }
                    Command::Deny { reason } => {
                        let run = get_in(&mut tx, scope, id).await?;
                        unarchived(&run)?;
                        if run.status != Status::PendingApproval {
                            return Err(conflict("Run is not pending approval."));
                        }
                        let reason = super::control::denial_reason(reason.as_deref())?;
                        match owner::deny_api(&mut tx, scope.project(), decode_id(id)?, &reason, actor)
                            .await
                            .map_err(store_error)?
                        {
                            Discarded::Discarded => {}
                            Discarded::Missing => return Err(ControlError::NotFound),
                            Discarded::Ended => {
                                return Err(conflict("Run is already terminal."));
                            }
                            Discarded::Released | Discarded::Started => {
                                return Err(ControlError::RevisionConflict);
                            }
                        }
                        let applied = completed(get_in(&mut tx, scope, id).await?);
                        if applied.run.status
                            != (Status::Failed {
                                reason: Some("approval_denied".to_owned()),
                            })
                        {
                            return Err(store_error("approval denial was not durably applied"));
                        }
                        Ok(applied)
                    }
                    Command::Pause => {
                        let run = get_in(&mut tx, scope, id).await?;
                        unarchived(&run)?;
                        if run.pending_control == Some(ControlKind::Pause) {
                            return Ok(Applied { run, inserted: None, result: ResultKind::Accepted });
                        }
                        if run.pending_control.is_some() {
                            return Err(conflict("Run control request is already pending."));
                        }
                        match run.status {
                            Status::Paused { .. } => Ok(completed(run)),
                            Status::Submitted | Status::Runnable => {
                                hold_result(owner::hold(&mut tx, scope.project(), decode_id(id)?, HoldReason::Paused).await.map_err(store_error)?)?;
                                record_completed_control(&mut tx, scope, id, "pause").await?;
                                Ok(completed(get_in(&mut tx, scope, id).await?))
                            }
                            Status::Running if run.channel == ControlChannel::None => {
                                return Err(conflict("Run worker is not available."));
                            }
                            Status::Running | Status::Blocked => {
                                request_pending(&mut tx, scope, id, "pause").await?;
                                let mut applied = completed(get_in(&mut tx, scope, id).await?);
                                applied.run.pending_control = Some(ControlKind::Pause);
                                applied.result = ResultKind::Accepted;
                                Ok(applied)
                            }
                            _ => Err(conflict("Run is not pausable.")),
                        }
                    }
                    Command::Unpause => {
                        let run = get_in(&mut tx, scope, id).await?;
                        unarchived(&run)?;
                        if run.pending_control == Some(ControlKind::Unpause) {
                            return Ok(Applied { run, inserted: None, result: ResultKind::Accepted });
                        }
                        if run.pending_control.is_some() {
                            return Err(conflict("Run control request is already pending."));
                        }
                        let Status::Paused { prior } = &run.status else {
                            if completed_unpause(&mut tx, scope, id).await? {
                                return Ok(completed(run));
                            }
                            return Err(conflict("Run is not paused."));
                        };
                        if matches!(prior.as_ref(), Status::Submitted | Status::Runnable) {
                            hold_result(owner::release(&mut tx, scope.project(), decode_id(id)?, HoldReason::Paused, actor).await.map_err(store_error)?)?;
                            record_completed_control(&mut tx, scope, id, "unpause").await?;
                            return Ok(completed(get_in(&mut tx, scope, id).await?));
                        }
                        request_pending(&mut tx, scope, id, "unpause").await?;
                        let mut applied = completed(get_in(&mut tx, scope, id).await?);
                        applied.run.pending_control = Some(ControlKind::Unpause);
                        applied.result = ResultKind::Accepted;
                        Ok(applied)
                    }
                    Command::Steer {
                        interrupt: true, ..
                    } => {
                        ensure_controllable(&run, true)?;
                        Err(unsupported("Combined steering and interruption"))
                    }
                    Command::Steer {
                        text,
                        stage,
                        interrupt: false,
                    } => {
                        signal(
                            &mut tx,
                            scope,
                            id,
                            run,
                            actor,
                            SignalKind::Steer,
                            stage.as_deref(),
                            Some(text),
                            SignalMode::Cancel,
                        )
                        .await
                    }
                    Command::Interrupt { text, stage } => {
                        signal(
                            &mut tx,
                            scope,
                            id,
                            run,
                            actor,
                            SignalKind::Interrupt,
                            stage.as_deref(),
                            text,
                            SignalMode::Cancel,
                        )
                        .await
                    }
                    Command::Answer { question, answer } => {
                        answer_question(&mut tx, scope, id, &question, &answer, actor).await
                    }
                    Command::Fork { .. } | Command::Rewind { .. } => {
                        Err(unsupported("Checkpoint lineage"))
                    }
                }
            }
            .await;
            match result {
                Ok(applied) => {
                    tx.commit().await.map_err(store_error)?;
                    Ok(applied)
                }
                Err(error) => {
                    tx.rollback().await.map_err(store_error)?;
                    Err(error)
                }
            }
        })
    }

    fn timeline<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Timeline, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            let run_id = decode_id(id)?;
            let (_, stages) = super::stages::completed_stages(&self.pool, scope, run_id)
                .await
                .map_err(api_error)?
                .ok_or(ControlError::NotFound)?;
            let checkpoints: Vec<(i32, i64, i32, String)> = sqlx::query_as(
                "SELECT execution, firing, attempt, checkpoint_sha FROM public.scarlett_api_run_stage_checkpoints WHERE org=$1 AND project_id=$2 AND run_id=$3 ORDER BY execution, firing, attempt LIMIT $4",
            )
            .bind(scope.org())
            .bind(scope.project())
            .bind(run_id)
            .bind(i64::from(scarlett_flow::limits::MAX_LOG_RECORDS as u32))
            .fetch_all(&self.pool)
            .await
            .map_err(store_error)?;
            let checkpoints: std::collections::BTreeMap<_, _> = checkpoints
                .into_iter()
                .map(|(execution, firing, attempt, sha)| ((execution, firing, attempt), sha))
                .collect();
            let entries = stages
                .into_iter()
                .zip(1_u64..)
                .map(|(stage, ordinal)| TimelineEntry {
                    ordinal,
                    checkpoint_seq: stage.first_event_seq,
                    execution: stage.execution as u64,
                    firing: u64::from(stage.firing),
                    attempt: stage.attempt,
                    node_name: stage.name,
                    visit: stage.visit,
                    stage: Some(stage.id),
                    workspace: None,
                    run_commit_sha: i32::try_from(stage.attempt).ok().and_then(|attempt| {
                        checkpoints.get(&(stage.execution, i64::from(stage.firing), attempt)).cloned()
                    }),
                    diff_summary: None,
                })
                .collect();
            Ok(Timeline {
                entries,
                forked_from: None,
            })
        })
    }
}
