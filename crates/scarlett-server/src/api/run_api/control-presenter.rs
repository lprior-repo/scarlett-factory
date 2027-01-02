use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;

use super::control::RunPresenter;
use super::runs::access::Scope as ReadScope;
use super::runs::codec::RunId as LegacyRunId;
use super::runs::port::{RunStore, RunView, StoreError};
use super::runs::shape::run_json;
use super::runs_store::PgRunStore;
use scarlett_runtime::api_runs::control::{ControlError, ControlKind, Run, RunId, Scope, Status};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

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

    #[test]
    fn budget_cancel_and_retry_keep_enriched_run_fields() {
        use super::super::runs::shape::{RunRecord, RunStatus};

        let id = LegacyRunId::from_u128(123);
        let at = jiff::Timestamp::from_second(42).unwrap();
        let mut record = RunRecord::new(id, "build", RunStatus::WaitingBudget, at);
        record.node_count = Some(7);
        record.edge_count = Some(9);
        record.automation = Some(json!({"name": "nightly"}));
        record.created_by = Some(json!({"name": "Alice"}));
        record.last_event_at = Some(at);
        record.repository_origin_url = Some("https://github.com/example/build.git".into());
        let mut view = RunView { run: record, children: 0, observed_at: at };
        let mut run = Run::new(id.to_string().parse().unwrap(), Status::WaitingBudget);
        run.pending_control = Some(ControlKind::Cancel);
        let cancel = control_body(&view, &run).unwrap();
        assert_eq!(cancel["lifecycle"]["status"]["kind"], "waiting-budget");
        assert_eq!(cancel["lifecycle"]["pending_control"], "cancel");
        run.status = Status::Runnable;
        run.pending_control = None;
        run.retried_from = Some(LegacyRunId::from_u128(122).to_string().parse().unwrap());
        view.run.status = RunStatus::Running;
        let retry = control_body(&view, &run).unwrap();
        assert_eq!(retry["retried_from"], LegacyRunId::from_u128(122).to_string());
        for body in [cancel, retry] {
            assert_eq!(body["workflow"]["node_count"], 7);
            assert_eq!(body["workflow"]["edge_count"], 9);
            assert_eq!(body["automation"]["name"], "nightly");
            assert_eq!(body["created_by"]["name"], "Alice");
            assert_eq!(body["timestamps"]["last_event_at"], json!(at));
            assert_eq!(body["repository"]["origin_url"], "https://github.com/example/build.git");
        }
    }
}

pub struct NativeRunPresenter {
    store: PgRunStore,
}

impl NativeRunPresenter {
    pub fn new(pool: PgPool) -> Self {
        Self {
            store: PgRunStore::new(pool),
        }
    }
}

fn store_error(error: impl std::fmt::Display) -> ControlError {
    ControlError::Store(error.to_string())
}

fn optional_id(id: Option<&RunId>) -> Value {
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
            let project = Uuid::parse_str(scope.project()).map_err(store_error)?;
            let id = LegacyRunId::from_str(run.id.as_str())
                .map_err(|_| ControlError::InvalidRunId)?;
            let view = self
                .store
                .get(&ReadScope::new(scope.org(), project), id)
                .await
                .map_err(|error| match error {
                    StoreError::NotFound => ControlError::NotFound,
                    other => store_error(other),
                })?;
            control_body(&view, run)
        })
    }
}

fn control_body(view: &RunView, run: &Run) -> Result<Value, ControlError> {
    let mut body = run_json(view);
    let mut status = json!({"kind": run.status.kind()});
    match &run.status {
        Status::Paused { prior } => status["prior"] = json!({"kind": prior.kind()}),
        Status::Failed { reason: Some(reason) } => {
            status["reason"] = json!(reason);
            body["lifecycle"]["error"] = json!({"message": reason});
        }
        Status::Dead => status["reason"] = json!("terminated"),
        Status::Failed { reason: None } => status["reason"] = json!("workflow_error"),
        _ => {}
    }
    body["lifecycle"]["status"] = status;
    body["lifecycle"]["pending_control"] = pending_control_json(run.pending_control);
    body["lifecycle"]["revision"] = json!(run.revision);
    body["lifecycle"]["channel"] = match run.channel {
        scarlett_runtime::api_runs::control::ControlChannel::None => json!({"kind": "none"}),
        scarlett_runtime::api_runs::control::ControlChannel::Available { steerable, live_turn } => {
            json!({"kind": "available", "steerable": steerable, "live_turn": live_turn})
        }
    };
    body["lifecycle"]["checkpoint_push"] = json!(run.checkpoint_push);
    body["current_question"] = serde_json::to_value(run.questions.first()).map_err(store_error)?;
    body["superseded_by"] = optional_id(run.superseded_by.as_ref());
    body["retried_from"] = optional_id(run.retried_from.as_ref());
    body["links"] = json!({
        "web": Value::Null,
        "self": format!("/api/v1/runs/{}", run.id),
        "timeline": format!("/api/v1/runs/{}/timeline", run.id),
        "questions": format!("/api/v1/runs/{}/questions", run.id)
    });
    Ok(body)
}
