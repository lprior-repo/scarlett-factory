use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;

use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::control::{
    Actor, Answer, Applied, Command, ControlChannel, ControlError, ControlKind, ControlStore,
    Question, QuestionId, QuestionType, ResultKind, Run, RunId, Scope, Status, Timeline,
};
use super::{ApiRunError, Identity, Start, ulid_to_uuid, uuid_to_ulid};
use crate::flow::owner::{self, Discarded, HoldChange, HoldReason};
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

fn store_error(error: impl std::fmt::Display) -> ControlError {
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
    ControlError::Conflict {
        detail: format!("{operation} is not supported by the flow engine."),
        code: Some("engine_operation_unsupported"),
    }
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

fn project(
    metadata: super::store::ControlRun,
    snapshot: owner::ControlSnapshot,
    id: &RunId,
) -> Result<Run, ControlError> {
    let mut status = match snapshot.status.as_str() {
        "success" => Status::Succeeded,
        "failed" => Status::Failed {
            reason: Some("workflow_error".to_owned()),
        },
        "cancelled" => Status::Failed {
            reason: Some("cancelled".to_owned()),
        },
        "halted" => Status::Failed {
            reason: Some("terminated".to_owned()),
        },
        "running"
            if snapshot
                .holds
                .iter()
                .any(|reason| *reason == HoldReason::Paused) =>
        {
            Status::Paused {
                prior: Box::new(if snapshot.questions.is_empty() {
                    Status::Running
                } else {
                    Status::Blocked
                }),
            }
        }
        "running"
            if snapshot
                .holds
                .iter()
                .any(|reason| *reason == HoldReason::Approval) =>
        {
            Status::PendingApproval
        }
        "running"
            if snapshot
                .holds
                .iter()
                .any(|reason| *reason == HoldReason::Submitted) =>
        {
            Status::Submitted
        }
        "running" if !snapshot.questions.is_empty() => Status::Blocked,
        "running" if snapshot.execution == 0 && snapshot.next_seq == 0 => Status::Runnable,
        "running" => Status::Running,
        other => return Err(store_error(format!("unknown flow status {other}"))),
    };
    let failure_reason = match &status {
        Status::Failed { reason } => reason.clone(),
        _ => None,
    };
    let questions = snapshot
        .questions
        .iter()
        .map(|question| {
            Ok(Question {
                id: question_id(question.key)?,
                text: question.text.clone(),
                stage: question.node.clone(),
                question_type: QuestionType::Freeform,
                options: Vec::new(),
                allow_freeform: false,
                timeout_seconds: None,
                context_display: None,
            })
        })
        .collect::<Result<Vec<_>, ControlError>>()?;
    Ok(Run {
        id: id.clone(),
        title: metadata.run.title,
        parent_id: metadata.run.parent.map(encode_id).transpose()?,
        status,
        archived: metadata.run.archived_at.is_some(),
        pending_control: None,
        revision: u64::try_from(snapshot.next_seq.max(0)).unwrap_or(u64::MAX),
        channel: ControlChannel::None,
        checkpoint_push: false,
        questions,
        timeline: Timeline::default(),
        retried_from: metadata.retried_from.map(encode_id).transpose()?,
        superseded_by: metadata.superseded_by.map(encode_id).transpose()?,
        failure_reason,
    })
}

async fn get_in(
    pool: &PgPool,
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
) -> Result<Run, ControlError> {
    let metadata = super::store::get_control(pool, scope, decode_id(id)?)
        .await
        .map_err(api_error)?;
    let snapshot = owner::control_snapshot_in(tx, scope.project(), decode_id(id)?)
        .await
        .map_err(store_error)?
        .ok_or(ControlError::NotFound)?;
    project(metadata, snapshot, id)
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
        if matches!(actor, Actor::Worker { .. }) {
            return Err(ControlError::UserRequired);
        }
        return Ok(());
    }
    let Actor::Worker { run_id } = actor else {
        return Ok(());
    };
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
        HoldChange::Changed | HoldChange::Unchanged => Ok(()),
        HoldChange::Missing => Err(ControlError::NotFound),
        HoldChange::Ended => Err(conflict("Run is already terminal.")),
    }
}

async fn cancel(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
) -> Result<Applied, ControlError> {
    let run = get_in(&self.pool, tx, scope, id).await?;
    unarchived(&run)?;
    if run.status.is_terminal() {
        return Err(conflict("Run is already terminal and cannot be cancelled."));
    }
    let run_id = decode_id(id)?;
    if run.status == Status::Submitted || run.status == Status::PendingApproval {
        match owner::discard(tx, scope.project(), run_id, None)
            .await
            .map_err(store_error)?
        {
            Discarded::Discarded | Discarded::Ended => {}
            Discarded::Released | Discarded::Started => {
                return Err(ControlError::RevisionConflict);
            }
            Discarded::Missing => return Err(ControlError::NotFound),
        }
        return Ok(completed(get_in(&self.pool, tx, scope, id).await?));
    }
    let accepted = owner::cancel_execution_in(tx, scope.project(), run_id, run.revision as i32)
        .await
        .map_err(store_error)?;
    if !accepted {
        return Err(ControlError::RevisionConflict);
    }
    let mut applied = completed(get_in(&self.pool, tx, scope, id).await?);
    applied.run.pending_control = Some(ControlKind::Cancel);
    applied.result = ResultKind::Accepted;
    Ok(applied)
}

async fn start(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
    resume: bool,
) -> Result<Applied, ControlError> {
    if resume {
        let _ = get_in(&self.pool, tx, scope, id).await?;
        return Err(unsupported("Checkpoint resume"));
    }
    let run = get_in(&self.pool, tx, scope, id).await?;
    unarchived(&run)?;
    if run.status != Status::Submitted {
        return Err(conflict(format!(
            "cannot start run: status is {}, expected submitted",
            run.status
        )));
    }
    if matches!(actor, Actor::Worker { run_id } if run.parent_id.as_ref() == Some(run_id)) {
        hold_result(
            owner::hold(tx, scope.project(), decode_id(id)?, HoldReason::Approval)
                .await
                .map_err(store_error)?,
        )?;
    }
    hold_result(
        owner::release(tx, scope.project(), decode_id(id)?, HoldReason::Submitted)
            .await
            .map_err(store_error)?,
    )?;
    Ok(completed(get_in(&self.pool, tx, scope, id).await?))
}

async fn answer(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    id: &RunId,
    question_id: &QuestionId,
    answer: &Answer,
) -> Result<Applied, ControlError> {
    let run = get_in(&self.pool, tx, scope, id).await?;
    unarchived(&run)?;
    let question = run
        .questions
        .iter()
        .find(|question| &question.id == question_id)
        .ok_or_else(|| conflict("Question no longer exists or was already answered."))?;
    let Answer::Text(text) = answer else {
        return Err(ControlError::Invalid {
            detail: "Flow ask steps accept only nonempty text answers.".to_owned(),
        });
    };
    super::control::validate_answer(question, answer)?;
    if text.len() > 4096 {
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
        owner::answer_execution_in(tx, scope.project(), key, Value::String(text.clone()))
            .await
            .map_err(store_error)?;
    if !accepted {
        return Err(ControlError::RevisionConflict);
    }
    Ok(Applied {
        run: get_in(&self.pool, tx, scope, id).await?,
        inserted: None,
        result: ResultKind::Answered,
    })
}

async fn retry(
    pool: &PgPool,
    scope: &Scope,
    id: &RunId,
    new_id: &RunId,
) -> Result<Applied, ControlError> {
    if id == new_id {
        return Err(ControlError::Invalid {
            detail: "new run id must differ from source run id".to_owned(),
        });
    }
    let source = super::store::get_control(pool, scope, decode_id(id)?)
        .await
        .map_err(api_error)?;
    let run = get_in(
        &pool,
        &mut pool.begin().await.map_err(store_error)?,
        scope,
        id,
    )
    .await?;
    unarchived(&run)?;
    if !run.status.is_terminal() {
        return Err(conflict(format!(
            "run {} must be terminal to retry; current status is {}",
            run.id, run.status
        )));
    }
    if source.superseded_by.is_some() {
        return Err(conflict("Run has already been retried."));
    }
    let metadata = super::store::get_control(pool, scope, decode_id(id)?)
        .await
        .map_err(api_error)?;
    let source = super::store::source(pool, scope, decode_id(id)?)
        .await
        .map_err(api_error)?;
    let mut start = Start {
        identity: Identity::Ulid(uuid_to_ulid(decode_id(new_id)?)),
        source: source.source,
        context: source.context,
        title: metadata.run.title.clone(),
        parent: metadata
            .run
            .parent
            .map(|parent| super::Parent::Ulid(uuid_to_ulid(parent))),
        labels: metadata.run.labels.clone(),
        settings: metadata.run.settings.clone(),
        alias: metadata.run.alias.clone(),
    };
    let _inserted = super::store::start_retry(pool, scope, start, decode_id(id)?)
        .await
        .map_err(api_error)?;
    let inserted_run = get_in(
        &pool,
        &mut pool.begin().await.map_err(store_error)?,
        scope,
        new_id,
    )
    .await?;
    let source_run = get_in(
        &pool,
        &mut pool.begin().await.map_err(store_error)?,
        scope,
        id,
    )
    .await?;
    Ok(Applied {
        run: source_run,
        inserted: Some(inserted_run),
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
            let metadata = super::store::get_control(&self.pool, scope, decode_id(id)?)
                .await
                .map_err(api_error)?;
            let snapshot = owner::control_snapshot(&self.pool, scope.project(), decode_id(id)?)
                .await
                .map_err(store_error)?
                .ok_or(ControlError::NotFound)?;
            project(metadata, snapshot, id)
        })
    }

    fn apply<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
        actor: &'a Actor,
        command: Command,
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            if matches!(command, Command::Retry { .. }) {
                let run = self.get(scope, id).await?;
                authorize(&run, actor, &command)?;
                let Command::Retry { new_id } = command else {
                    unreachable!()
                };
                return retry(&self.pool, scope, id, &new_id).await;
            }
            let mut tx = self.pool.begin().await.map_err(store_error)?;
            let result = async {
                let run = get_in(&self.pool, &mut tx, scope, id).await?;
                authorize(&run, actor, &command)?;
                match command {
                    Command::Cancel => cancel(&mut tx, scope, id).await,
                    Command::Start { resume } => start(&mut tx, scope, id, actor, resume).await,
                    Command::Approve => {
                        let run = get_in(&self.pool, &mut tx, scope, id).await?;
                        if run.status != Status::PendingApproval {
                            return Err(conflict("Run is not pending approval."));
                        }
                        hold_result(
                            owner::release(
                                &mut tx,
                                scope.project(),
                                decode_id(id)?,
                                HoldReason::Approval,
                            )
                            .await
                            .map_err(store_error)?,
                        )?;
                        Ok(completed(get_in(&self.pool, &mut tx, scope, id).await?))
                    }
                    Command::Deny { .. } => {
                        let run = get_in(&self.pool, &mut tx, scope, id).await?;
                        if run.status != Status::PendingApproval {
                            return Err(conflict("Run is not pending approval."));
                        }
                        let accepted = owner::cancel_execution_in(
                            &mut tx,
                            scope.project(),
                            decode_id(id)?,
                            run.revision as i32,
                        )
                        .await
                        .map_err(store_error)?;
                        if !accepted {
                            return Err(ControlError::RevisionConflict);
                        }
                        Ok(completed(get_in(&self.pool, &mut tx, scope, id).await?))
                    }
                    Command::Pause => {
                        let run = get_in(&self.pool, &mut tx, scope, id).await?;
                        if !matches!(run.status, Status::Running | Status::Blocked) {
                            return Err(conflict("Run is not pausable."));
                        }
                        hold_result(
                            owner::hold(
                                &mut tx,
                                scope.project(),
                                decode_id(id)?,
                                HoldReason::Paused,
                            )
                            .await
                            .map_err(store_error)?,
                        )?;
                        Ok(completed(get_in(&self.pool, &mut tx, scope, id).await?))
                    }
                    Command::Unpause => {
                        let run = get_in(&self.pool, &mut tx, scope, id).await?;
                        if !matches!(run.status, Status::Paused { .. }) {
                            return Err(conflict("Run is not paused."));
                        }
                        hold_result(
                            owner::release(
                                &mut tx,
                                scope.project(),
                                decode_id(id)?,
                                HoldReason::Paused,
                            )
                            .await
                            .map_err(store_error)?,
                        )?;
                        Ok(completed(get_in(&self.pool, &mut tx, scope, id).await?))
                    }
                    Command::Steer { .. } => Err(unsupported("Steering")),
                    Command::Interrupt { .. } => Err(unsupported("Interrupting")),
                    Command::Answer { question, answer } => {
                        answer(&mut tx, scope, id, &question, &answer).await
                    }
                    Command::Retry { .. } | Command::Fork { .. } | Command::Rewind { .. } => {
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
            let _ = self.get(scope, id).await?;
            Err(unsupported("Checkpoint timelines"))
        })
    }
}
