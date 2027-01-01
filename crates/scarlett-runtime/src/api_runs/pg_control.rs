use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;

use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};
use ulid::Ulid;
use uuid::Uuid;

use super::control::{
    Actor, Answer, Applied, Command, ControlChannel, ControlError, ControlKind, ControlStore,
    InterviewOption, Question, QuestionId, QuestionType, ResultKind, Run, RunId, Scope, Status,
};
use super::{ApiRunError, store};
use crate::flow::owner;
use crate::flow::steps::Job;
use crate::flow::store::codec;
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

fn store_error(error: sqlx::Error) -> ControlError {
    ControlError::Store(error.to_string())
}

fn run_uuid(id: &RunId) -> Result<Uuid, ControlError> {
    let ulid = Ulid::from_str(id.as_str()).map_err(|_| ControlError::InvalidRunId)?;
    Ok(super::ulid_to_uuid(ulid))
}

fn run_id(id: Uuid) -> Result<RunId, ControlError> {
    RunId::from_str(&super::uuid_to_ulid(id).to_string())
}

fn optional_id(id: Option<Uuid>) -> Result<Option<RunId>, ControlError> {
    id.map(run_id).transpose()
}

fn api_error(error: ApiRunError) -> ControlError {
    match error {
        ApiRunError::NotFound => ControlError::NotFound,
        ApiRunError::Invalid(_) | ApiRunError::TooLarge(_) => ControlError::InvalidRunId,
        other => ControlError::Store(other.to_string()),
    }
}

fn status_kind(status: &Status) -> &'static str {
    status.kind()
}

fn encode_status(status: &Status) -> (String, Option<String>, Option<String>) {
    let reason = match status {
        Status::Failed { reason } => reason.clone(),
        _ => None,
    };
    let prior = match status {
        Status::Paused { prior } => Some(prior.kind().to_owned()),
        _ => None,
    };
    (status_kind(status).to_owned(), prior, reason)
}

fn decode_status(
    kind: &str,
    prior: Option<&str>,
    reason: Option<String>,
    flow: &str,
) -> Result<Status, ControlError> {
    if !kind.is_empty() {
        return match kind {
            "submitted" => Ok(Status::Submitted),
            "pending" => Ok(Status::PendingApproval),
            "runnable" => Ok(Status::Runnable),
            "starting" => Ok(Status::Starting),
            "running" => Ok(Status::Running),
            "blocked" => Ok(Status::Blocked),
            "removing" => Ok(Status::Removing),
            "succeeded" => Ok(Status::Succeeded),
            "failed" => Ok(Status::Failed { reason }),
            "dead" => Ok(Status::Dead),
            "paused" => {
                let prior = prior.ok_or_else(|| ControlError::Store("paused run has no prior status".into()))?;
                let prior = decode_prior(prior)?;
                Ok(Status::Paused { prior: Box::new(prior) })
            }
            _ => Err(ControlError::Store(format!("unknown control status {kind}"))),
        };
    }
    match flow {
        "running" => Ok(Status::Running),
        "success" => Ok(Status::Succeeded),
        "failed" => Ok(Status::Failed { reason }),
        "cancelled" => Ok(Status::Failed { reason: Some("cancelled".into()) }),
        "halted" => Ok(Status::Dead),
        _ => Err(ControlError::Store(format!("unknown flow status {flow}"))),
    }
}

fn decode_prior(value: &str) -> Result<Status, ControlError> {
    match value {
        "submitted" => Ok(Status::Submitted),
        "pending" => Ok(Status::PendingApproval),
        "runnable" => Ok(Status::Runnable),
        "starting" => Ok(Status::Starting),
        "running" => Ok(Status::Running),
        "blocked" => Ok(Status::Blocked),
        "succeeded" => Ok(Status::Succeeded),
        "failed" => Ok(Status::Failed { reason: None }),
        "dead" => Ok(Status::Dead),
        _ => Err(ControlError::Store(format!("unknown prior status {value}"))),
    }
}

fn decode_pending(value: Option<String>) -> Result<Option<ControlKind>, ControlError> {
    value.map(|value| match value.as_str() {
        "cancel" => Ok(ControlKind::Cancel),
        "start" => Ok(ControlKind::Start),
        "approve" => Ok(ControlKind::Approve),
        "deny" => Ok(ControlKind::Deny),
        "pause" => Ok(ControlKind::Pause),
        "unpause" => Ok(ControlKind::Unpause),
        "steer" => Ok(ControlKind::Steer),
        "interrupt" => Ok(ControlKind::Interrupt),
        _ => Err(ControlError::Store(format!("unknown pending control {value}"))),
    }).transpose()
}

fn pending_name(value: Option<ControlKind>) -> Option<&'static str> {
    value.map(|value| match value {
        ControlKind::Cancel => "cancel",
        ControlKind::Start => "start",
        ControlKind::Approve => "approve",
        ControlKind::Deny => "deny",
        ControlKind::Pause => "pause",
        ControlKind::Unpause => "unpause",
        ControlKind::Steer => "steer",
        ControlKind::Interrupt => "interrupt",
    })
}

fn decode_question(value: &Value) -> Result<Question, ControlError> {
    let object = value.as_object().ok_or_else(|| ControlError::Store("invalid question".into()))?;
    let text = |name: &str| object.get(name).and_then(Value::as_str).map(str::to_owned)
        .ok_or_else(|| ControlError::Store(format!("invalid question {name}")));
    let id = QuestionId::from_str(&text("id")?).map_err(|_| ControlError::Store("invalid question id".into()))?;
    let question_type = match text("question_type")?.as_str() {
        "yes_no" => QuestionType::YesNo,
        "multiple_choice" => QuestionType::MultipleChoice,
        "multi_select" => QuestionType::MultiSelect,
        "freeform" => QuestionType::Freeform,
        "confirmation" => QuestionType::Confirmation,
        _ => return Err(ControlError::Store("invalid question type".into())),
    };
    let options = object.get("options").and_then(Value::as_array)
        .ok_or_else(|| ControlError::Store("invalid question options".into()))?
        .iter().map(|value| {
            let key = value.get("key").and_then(Value::as_str).ok_or_else(|| ControlError::Store("invalid option".into()))?;
            let label = value.get("label").and_then(Value::as_str).ok_or_else(|| ControlError::Store("invalid option".into()))?;
            Ok(InterviewOption {
                key: key.into(), label: label.into(),
                description: value.get("description").and_then(Value::as_str).map(str::to_owned),
                preview: value.get("preview").and_then(Value::as_str).map(str::to_owned),
            })
        }).collect::<Result<Vec<_>, ControlError>>()?;
    Ok(Question {
        id, text: text("text")?, stage: text("stage")?, question_type, options,
        allow_freeform: object.get("allow_freeform").and_then(Value::as_bool).unwrap_or(false),
        timeout_seconds: object.get("timeout_seconds").and_then(Value::as_u64),
        context_display: object.get("context_display").and_then(Value::as_str).map(str::to_owned),
    })
}

fn decode_channel(row: &PgRow) -> Result<ControlChannel, ControlError> {
    match row.try_get::<String, _>("channel").map_err(store_error)?.as_str() {
        "none" => Ok(ControlChannel::None),
        "available" => Ok(ControlChannel::Available {
            steerable: row.try_get("steerable").map_err(store_error)?,
            live_turn: row.try_get("live_turn").map_err(store_error)?,
        }),
        value => Err(ControlError::Store(format!("unknown control channel {value}"))),
    }
}

fn decode_run(row: &PgRow, questions: Vec<Question>) -> Result<Run, ControlError> {
    let id = run_id(row.try_get("run_id").map_err(store_error)?)?;
    let control = row.try_get::<String, _>("control_status").map_err(store_error)?;
    let flow = row.try_get::<Option<String>, _>("flow_status").map_err(store_error)?;
    let control = if flow.is_some()
        && matches!(control.as_str(), "runnable" | "starting" | "running" | "blocked" | "removing")
    {
        ""
    } else {
        &control
    };
    let status = decode_status(
        control,
        row.try_get::<Option<String>, _>("prior_status").map_err(store_error)?.as_deref(),
        row.try_get::<Option<String>, _>("status_reason").map_err(store_error)?,
        flow.as_deref().unwrap_or(""),
    )?;
    let status = if matches!(status, Status::Running) && !questions.is_empty() {
        Status::Blocked
    } else {
        status
    };
    let revision = row.try_get::<i64, _>("revision").map_err(store_error)?;
    let revision = u64::try_from(revision).map_err(|_| ControlError::Store("invalid revision".into()))?;
    let timeline = serde_json::from_value(row.try_get("timeline").map_err(store_error)?)
        .map_err(|error| ControlError::Store(format!("invalid timeline: {error}")))?;
    let mut channel = decode_channel(row)?;
    if matches!(status, Status::Running | Status::Blocked) && channel == ControlChannel::None {
        channel = ControlChannel::Available { steerable: false, live_turn: false };
    }
    Ok(Run {
        id,
        title: row.try_get("title").map_err(store_error)?,
        parent_id: optional_id(row.try_get("parent_run").map_err(store_error)?)?,
        status,
        archived: row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("archived_at")
            .map_err(store_error)?.is_some(),
        pending_control: decode_pending(row.try_get("pending_control").map_err(store_error)?)?,
        revision,
        channel,
        checkpoint_push: row.try_get("checkpoint_push").map_err(store_error)?,
        questions,
        timeline,
        retried_from: optional_id(row.try_get("retried_from").map_err(store_error)?)?,
        superseded_by: optional_id(row.try_get("superseded_by").map_err(store_error)?)?,
        failure_reason: row.try_get("failure_reason").map_err(store_error)?,
    })
}

fn live_question(key: StepKey, job: &Job) -> Result<Question, ControlError> {
    if job.kind != "ask" {
        return Err(ControlError::Store("wait step is not a question".into()));
    }
    let text = job.config.get("question").and_then(Value::as_str)
        .ok_or_else(|| ControlError::Store("question has no text".into()))?;
    let generated = format!("q-{}-{}", key.firing, key.attempt);
    let id = job.config.get("id").and_then(Value::as_str).unwrap_or(&generated);
    let id = QuestionId::from_str(id).map_err(|_| ControlError::Store("invalid question id".into()))?;
    let question_type = match job.config.get("question_type").and_then(Value::as_str).unwrap_or("freeform") {
        "yes_no" => QuestionType::YesNo,
        "multiple_choice" => QuestionType::MultipleChoice,
        "multi_select" => QuestionType::MultiSelect,
        "confirmation" => QuestionType::Confirmation,
        "freeform" => QuestionType::Freeform,
        _ => return Err(ControlError::Store("invalid question type".into())),
    };
    let options = job.config.get("options").and_then(Value::as_array).map(|values| {
        values.iter().map(|value| {
            Ok(InterviewOption {
                key: value.get("key").and_then(Value::as_str)
                    .ok_or_else(|| ControlError::Store("invalid option".into()))?.to_owned(),
                label: value.get("label").and_then(Value::as_str).unwrap_or("").to_owned(),
                description: value.get("description").and_then(Value::as_str).map(str::to_owned),
                preview: value.get("preview").and_then(Value::as_str).map(str::to_owned),
            })
        }).collect::<Result<Vec<_>, ControlError>>()
    }).transpose()?.unwrap_or_default();
    Ok(Question {
        id,
        text: text.to_owned(),
        stage: job.node.clone(),
        question_type,
        options,
        allow_freeform: job.config.get("allow_freeform").and_then(Value::as_bool).unwrap_or(false),
        timeout_seconds: job.config.get("timeout_seconds").and_then(Value::as_u64),
        context_display: job.config.get("context_display").and_then(Value::as_str).map(str::to_owned),
    })
}

async fn live_questions_on(
    conn: &mut PgConnection,
    scope: &Scope,
    run: Uuid,
) -> Result<Vec<(StepKey, Question)>, ControlError> {
    let rows = sqlx::query(
        "SELECT s.execution, s.firing, s.attempt, s.body
         FROM flow.step s JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.status = 'running'
           AND s.queue = 'wait' AND s.state = 'queued' AND s.signal IS NULL
         ORDER BY s.firing, s.attempt",
    )
    .bind(scope.project())
    .bind(run)
    .fetch_all(&mut *conn)
    .await
    .map_err(store_error)?;
    let mut questions = Vec::new();
    for row in rows {
        let key = StepKey {
            run_id: run,
            execution: row.try_get("execution").map_err(store_error)?,
            firing: row.try_get("firing").map_err(store_error)?,
            attempt: row.try_get("attempt").map_err(store_error)?,
        };
        let bytes: Vec<u8> = row.try_get("body").map_err(store_error)?;
        let body = codec::unpack(&bytes).map_err(store_error)?;
        let job: Job = serde_json::from_str(&body)
            .map_err(|error| ControlError::Store(format!("invalid wait step: {error}")))?;
        if job.kind == "ask" {
            questions.push((key, live_question(key, &job)?));
        }
    }
    Ok(questions)
}

async fn live_questions(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
) -> Result<Vec<(StepKey, Question)>, ControlError> {
    live_questions_on(&mut *pool.acquire().await.map_err(store_error)?, scope, run).await
}

async fn load_on(
    conn: &mut PgConnection,
    scope: &Scope,
    id: &RunId,
) -> Result<Run, ControlError> {
    let run = run_uuid(id)?;
    let row = sqlx::query(
        "SELECT m.*, f.status AS flow_status
         FROM public.scarlett_api_runs m
         LEFT JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(&mut *conn)
    .await
    .map_err(store_error)?
    .ok_or(ControlError::NotFound)?;
    let live = live_questions_on(conn, scope, run).await?;
    let stored: Value = row.try_get("questions").map_err(store_error)?;
    let mut questions = stored.as_array().ok_or_else(|| ControlError::Store("invalid questions".into()))?
        .iter().map(decode_question).collect::<Result<Vec<_>, _>>()?;
    questions.extend(live.iter().map(|(_, question)| question.clone()));
    decode_run(&row, questions)
}

async fn load(pool: &PgPool, scope: &Scope, id: &RunId) -> Result<Run, ControlError> {
    load_on(&mut *pool.acquire().await.map_err(store_error)?, scope, id).await
}

fn answer_value(answer: &Answer) -> Value {
    Value::String(match answer {
        Answer::Yes => "yes".into(),
        Answer::No => "no".into(),
        Answer::Selected(key) => key.clone(),
        Answer::MultiSelected(keys) => keys.join(","),
        Answer::Text(text) => text.clone(),
        Answer::Interrupted => "interrupted".into(),
        Answer::Skipped => "skipped".into(),
        Answer::Timeout => "timeout".into(),
    })
}

async fn persist(
    conn: &mut PgConnection,
    scope: &Scope,
    current: &Run,
    next: &Run,
) -> Result<(), ControlError> {
    let run = run_uuid(&current.id)?;
    let (status, prior, reason) = encode_status(&next.status);
    let questions = serde_json::to_value(&next.questions)
        .map_err(|error| ControlError::Store(error.to_string()))?;
    let timeline = serde_json::to_value(&next.timeline)
        .map_err(|error| ControlError::Store(error.to_string()))?;
    let (channel, steerable, live_turn) = match next.channel {
        ControlChannel::None => ("none", false, false),
        ControlChannel::Available { steerable, live_turn } => ("available", steerable, live_turn),
    };
    let updated = sqlx::query(
        "UPDATE public.scarlett_api_runs SET
           control_status = $4, prior_status = $5, status_reason = $6,
           failure_reason = $7, pending_control = $8, revision = $9,
           channel = $10, steerable = $11, live_turn = $12,
           checkpoint_push = $13, questions = $14, timeline = $15,
           retried_from = $16, superseded_by = $17, archived_at = CASE WHEN $18 THEN COALESCE(archived_at, now()) ELSE NULL END
         WHERE org = $1 AND project_id = $2 AND run_id = $3 AND revision = $19",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .bind(status)
    .bind(prior)
    .bind(reason)
    .bind(&next.failure_reason)
    .bind(pending_name(next.pending_control))
    .bind(i64::try_from(next.revision).map_err(|_| ControlError::Store("revision overflow".into()))?)
    .bind(channel)
    .bind(steerable)
    .bind(live_turn)
    .bind(next.checkpoint_push)
    .bind(questions)
    .bind(timeline)
    .bind(next.retried_from.as_ref().map(RunId::uuid))
    .bind(next.superseded_by.as_ref().map(RunId::uuid))
    .bind(next.archived)
    .bind(i64::try_from(current.revision).map_err(|_| ControlError::Store("revision overflow".into()))?)
    .execute(&mut *conn)
    .await
    .map_err(store_error)?;
    if updated.rows_affected() != 1 {
        return Err(ControlError::RevisionConflict);
    }
    Ok(())
}

impl PgControlStore {
    async fn apply_inner(
        &self,
        scope: &Scope,
        id: &RunId,
        actor: &Actor,
        command: Command,
    ) -> Result<Applied, ControlError> {
        let mut tx = self.pool.begin().await.map_err(store_error)?;
        let lock = run_uuid(id)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "api-run-control/{}:{}/{}:{}/{}",
                scope.org().len(),
                scope.org(),
                scope.project().len(),
                scope.project(),
                lock
            ))
            .execute(&mut *tx)
            .await
            .map_err(store_error)?;
        let current = load(&self.pool, scope, id).await?;
        let applied = super::control::transition(&current, actor, &command)?;
        match &command {
            Command::Start { resume: true }
            | Command::Steer { .. }
            | Command::Interrupt { .. }
            | Command::Fork { .. }
            | Command::Rewind { .. } => {
                return Err(ControlError::Unavailable {
                    detail: "Scarlett flow runs do not provide this live control or checkpoint operation.".into(),
                    code: Some("worker_control_unavailable"),
                });
            }
            Command::Answer { question, answer } => {
                let run = run_uuid(id)?;
                let live = live_questions(&self.pool, scope, run).await?;
                let Some((key, _)) = live.iter().find(|(_, item)| &item.id == question) else {
                    return Err(ControlError::Conflict {
                        detail: "Question no longer exists or was already answered.".into(),
                        code: None,
                    });
                };
                let delivered = owner::answer_execution(
                    &self.pool,
                    scope.project(),
                    *key,
                    answer_value(answer),
                )
                .await
                .map_err(store_error)?;
                if !delivered {
                    return Err(ControlError::Conflict {
                        detail: "Question no longer exists or was already answered.".into(),
                        code: None,
                    });
                }
            }
            Command::Retry { new_id } => {
                let inserted = store::retry(&self.pool, &super::Scope::from(scope), run_uuid(id)?, run_uuid(new_id)?)
                    .await
                    .map_err(api_error)?;
                let inserted = load(&self.pool, scope, &RunId::from_uuid(inserted)).await?;
                return Ok(Applied {
                    run: load(&self.pool, scope, id).await?,
                    inserted: Some(inserted),
                    result: ResultKind::Completed,
                });
            }
            _ => {}
        }
        if let Some(next) = &applied.inserted {
            return Err(ControlError::Unavailable {
                detail: format!("cannot persist inserted run {}", next.id),
                code: None,
            });
        }
        match &command {
            Command::Start { .. } if applied.run.status != Status::PendingApproval => {
                store::start_submitted(&self.pool, &super::Scope::from(scope), run_uuid(id)?)
                    .await
                    .map_err(api_error)?;
            }
            Command::Approve => {
                store::start_submitted(&self.pool, &super::Scope::from(scope), run_uuid(id)?)
                    .await
                    .map_err(api_error)?;
            }
            Command::Cancel if applied.result == ResultKind::Accepted && current.pending_control != Some(ControlKind::Cancel) => {
                let execution = sqlx::query_scalar::<_, i32>(
                    "SELECT execution FROM flow.run WHERE project_id = $1 AND run_id = $2",
                )
                .bind(scope.project())
                .bind(run_uuid(id)?)
                .fetch_one(&self.pool)
                .await
                .map_err(store_error)?;
                let delivered = owner::cancel_execution(&self.pool, scope.project(), run_uuid(id)?, execution)
                    .await
                    .map_err(store_error)?;
                if !delivered {
                    return Err(ControlError::Conflict {
                        detail: "Run is not cancellable.".into(),
                        code: None,
                    });
                }
            }
            _ => {}
        }
        persist(&mut tx, scope, &current, &applied.run).await?;
        tx.commit().await.map_err(store_error)?;
        Ok(Applied {
            run: load(&self.pool, scope, id).await?,
            inserted: None,
            result: applied.result,
        })
    }
}

impl ControlStore for PgControlStore {
    fn get<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Run, ControlError>> + Send + 'a>> {
        Box::pin(async move { load(&self.pool, scope, id).await })
    }

    fn apply<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
        actor: &'a Actor,
        command: Command,
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>> {
        Box::pin(async move { self.apply_inner(scope, id, actor, command).await })
    }
}
