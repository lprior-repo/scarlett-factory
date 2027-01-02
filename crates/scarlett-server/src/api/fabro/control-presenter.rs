use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;

use super::control::RunPresenter;
use super::runs::codec::RunId as LegacyRunId;
use super::runs::port::RunView;
use super::runs::shape::{FailureReason, RunRecord, RunStatus, run_json};
use scarlett_runtime::api_runs::control::ControlKind;
use scarlett_runtime::api_runs::control::{ControlError, Run, RunId, Scope, Status};
use scarlett_runtime::api_runs::{
    ApiRunError, FailureReason as StoredFailureReason, Scope as ApiScope, get, timing, uuid_to_ulid,
};
use serde_json::{Value, json};

fn pending_control_json(control: Option<ControlKind>) -> Value {
    match control {
        Some(control) => json!(format!("{control:?}").to_lowercase()),
        None => Value::Null,
    }
}

#[cfg(test)]
mod pending_control_tests {
    use super::*;

    #[test]
    fn pending_control_is_a_json_string_or_null() {
        assert_eq!(
            pending_control_json(Some(ControlKind::Cancel)),
            json!("cancel")
        );
        assert_eq!(
            pending_control_json(Some(ControlKind::Pause)),
            json!("pause")
        );
        assert_eq!(
            pending_control_json(Some(ControlKind::Unpause)),
            json!("unpause")
        );
        assert_eq!(pending_control_json(None), Value::Null);
    }
}
use sqlx::PgPool;
use uuid::Uuid;

pub struct NativeRunPresenter {
    pool: PgPool,
}

impl NativeRunPresenter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn store_error(error: impl std::fmt::Display) -> ControlError {
    ControlError::Store(error.to_string())
}

fn run_uuid(id: &RunId) -> Result<Uuid, ControlError> {
    let ulid = ulid::Ulid::from_str(id.as_str()).map_err(|_| ControlError::InvalidRunId)?;
    Ok(scarlett_runtime::api_runs::ulid_to_uuid(ulid))
}

fn public_id(id: Uuid) -> Result<RunId, ControlError> {
    RunId::from_str(&uuid_to_ulid(id).to_string())
}

fn legacy_id(id: RunId) -> Result<LegacyRunId, ControlError> {
    let id = run_uuid(&id)?;
    Ok(LegacyRunId::from_u128(id.as_u128()))
}

fn stored_status(status: scarlett_runtime::api_runs::RunStatus) -> RunStatus {
    match status {
        scarlett_runtime::api_runs::RunStatus::Running => RunStatus::Running,
        scarlett_runtime::api_runs::RunStatus::WaitingBudget => RunStatus::WaitingBudget,
        scarlett_runtime::api_runs::RunStatus::Succeeded => RunStatus::Succeeded,
        scarlett_runtime::api_runs::RunStatus::Failed(StoredFailureReason::Cancelled) => {
            RunStatus::Failed(FailureReason::Cancelled)
        }
        scarlett_runtime::api_runs::RunStatus::Failed(StoredFailureReason::Terminated) => {
            RunStatus::Failed(FailureReason::Terminated)
        }
        scarlett_runtime::api_runs::RunStatus::Failed(StoredFailureReason::WorkflowError) => {
            RunStatus::Failed(FailureReason::WorkflowError)
        }
    }
}

fn control_status(status: &Status) -> RunStatus {
    match status {
        Status::Succeeded => RunStatus::Succeeded,
        Status::Dead => RunStatus::Failed(FailureReason::Terminated),
        Status::Failed { reason } => match reason.as_deref() {
            Some("cancelled") => RunStatus::Failed(FailureReason::Cancelled),
            Some("terminated") => RunStatus::Failed(FailureReason::Terminated),
            _ => RunStatus::Failed(FailureReason::WorkflowError),
        },
        _ => RunStatus::Running,
    }
}

fn optional_id(id: Option<RunId>) -> Value {
    id.map(|id| Value::String(id.to_string()))
        .unwrap_or(Value::Null)
}

impl RunPresenter for NativeRunPresenter {
    fn present<'a>(
        &'a self,
        scope: &'a Scope,
        run: &'a Run,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            let id = run_uuid(&run.id)?;
            let api_scope = ApiScope::new(scope.org(), scope.project()).map_err(store_error)?;
            let stored = get(&self.pool, &api_scope, id)
                .await
                .map_err(|error| match error {
                    ApiRunError::NotFound => ControlError::NotFound,
                    other => store_error(other),
                })?;
            if stored.id != id {
                return Err(ControlError::NotFound);
            }
            let children = sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM public.scarlett_api_runs
                 WHERE org = $1 AND project_id = $2 AND parent_run = $3",
            )
            .bind(scope.org())
            .bind(scope.project())
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(store_error)?;
            let timing = timing(&self.pool, &api_scope, id)
                .await
                .map_err(store_error)?;
            let created_at =
                jiff::Timestamp::from_second(stored.created_at.timestamp()).map_err(store_error)?;
            let started_at = (timing.started_at.timestamp() > 0)
                .then(|| jiff::Timestamp::from_second(timing.started_at.timestamp()))
                .transpose()
                .map_err(store_error)?;
            let completed_at = timing
                .finished_at
                .map(|value| jiff::Timestamp::from_second(value.timestamp()))
                .transpose()
                .map_err(store_error)?;
            let parent_id = stored.parent.map(public_id).transpose()?;
            let status = if matches!(
                &run.status,
                Status::Running | Status::Blocked | Status::Paused { .. }
            ) {
                stored_status(stored.lifecycle)
            } else {
                control_status(&run.status)
            };
            let record = RunRecord {
                id: legacy_id(run.id.clone())?,
                title: stored.title,
                status,
                parent_id: parent_id.clone().map(legacy_id).transpose()?,
                archived_at: stored
                    .archived_at
                    .map(|value| jiff::Timestamp::from_second(value.timestamp()))
                    .transpose()
                    .map_err(store_error)?,
                labels: stored.labels,
                workflow_slug: stored.workflow.clone(),
                workflow_name: stored.workflow.clone(),
                repository_origin_url: stored.source.clone(),
                goal: stored
                    .context
                    .as_ref()
                    .and_then(|context| context.get("goal"))
                    .and_then(|goal| match goal {
                        Value::String(goal) => Some(goal.as_str()),
                        Value::Object(goal) => goal.get("value").and_then(Value::as_str),
                        _ => None,
                    })
                    .unwrap_or_default()
                    .to_owned(),
                created_at,
                started_at,
                completed_at,
            };
            let view = RunView {
                run: record,
                children: u64::try_from(children).map_err(store_error)?,
                observed_at: jiff::Timestamp::now(),
            };
            let mut body = run_json(&view);
            body["lifecycle"]["status"]["kind"] = json!(run.status.kind());
            if let Status::Paused { prior } = &run.status {
                body["lifecycle"]["status"]["prior"] = json!({ "kind": prior.kind() });
            }
            if let Status::Failed {
                reason: Some(reason),
            } = &run.status
            {
                body["lifecycle"]["status"]["reason"] = json!(reason);
                body["lifecycle"]["error"] = json!({ "message": reason });
            }
            body["lifecycle"]["pending_control"] = pending_control_json(run.pending_control);
            body["lifecycle"]["revision"] = json!(run.revision);
            body["lifecycle"]["channel"] = match run.channel {
                scarlett_runtime::api_runs::control::ControlChannel::None => {
                    json!({ "kind": "none" })
                }
                scarlett_runtime::api_runs::control::ControlChannel::Available {
                    steerable,
                    live_turn,
                } => json!({ "kind": "available", "steerable": steerable, "live_turn": live_turn }),
            };
            body["lifecycle"]["checkpoint_push"] = json!(run.checkpoint_push);
            body["current_question"] = match run.questions.first() {
                Some(question) => serde_json::to_value(question).map_err(store_error)?,
                None => Value::Null,
            };
            body["superseded_by"] = optional_id(run.superseded_by.clone());
            body["retried_from"] = optional_id(run.retried_from.clone());
            body["links"] = json!({
                "web": Value::Null,
                "self": format!("/api/v1/runs/{}", run.id),
                "timeline": format!("/api/v1/runs/{}/timeline", run.id),
                "questions": format!("/api/v1/runs/{}/questions", run.id)
            });
            Ok(body)
        })
    }
}
