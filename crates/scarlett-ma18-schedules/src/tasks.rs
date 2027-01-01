use std::sync::Arc;

use futures_util::StreamExt;
use serde_json::Value;

use crate::domain::*;
use crate::ports::*;

pub struct BackgroundTaskService {
    store: Arc<dyn BackgroundTaskStore>,
    runner: Arc<dyn BackgroundTaskRunner>,
    events: Arc<dyn TaskEvents>,
}

impl BackgroundTaskService {
    pub fn new(
        store: Arc<dyn BackgroundTaskStore>,
        runner: Arc<dyn BackgroundTaskRunner>,
        events: Arc<dyn TaskEvents>,
    ) -> Self {
        Self {
            store,
            runner,
            events,
        }
    }

    pub fn resource_scope(
        principal: &Principal,
        requested: Option<&str>,
    ) -> Result<Option<String>, PortError> {
        match (principal.resource_id.as_deref(), requested) {
            (None, Some(_)) => Err(PortError::Forbidden(
                "Access denied: authenticated resourceId is empty".to_owned(),
            )),
            (Some(authenticated), Some(requested)) if authenticated != requested => {
                Err(PortError::Forbidden(
                    "Access denied: resourceId does not match the authenticated resource"
                        .to_owned(),
                ))
            }
            (Some(authenticated), _) => Ok(Some(authenticated.to_owned())),
            (None, None) => Ok(None),
        }
    }

    pub async fn list(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        mut filter: TaskFilter,
    ) -> Result<TaskPage, PortError> {
        principal.require(READ_BACKGROUND_TASKS)?;
        filter.resource_id = Self::resource_scope(principal, filter.resource_id.as_deref())?;
        self.store.list(scope, &filter).await
    }

    pub async fn get(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<BackgroundTask, PortError> {
        principal.require(READ_BACKGROUND_TASKS)?;
        let resource = Self::resource_scope(principal, None)?;
        let task = self
            .store
            .get(scope, id)
            .await?
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))?;
        if resource
            .as_deref()
            .is_some_and(|resource| task.resource_id.as_deref() != Some(resource))
        {
            return Err(PortError::NotFound("Background task not found".to_owned()));
        }
        Ok(task)
    }

    pub async fn resume(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
        resume_data: Value,
        suspended_at: Option<i64>,
    ) -> Result<BackgroundTask, PortError> {
        principal.require(EXECUTE_BACKGROUND_TASKS)?;
        let resource = Self::resource_scope(principal, None)?;
        let task = self
            .store
            .get(scope, id)
            .await?
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))?;
        if resource
            .as_deref()
            .is_some_and(|resource| task.resource_id.as_deref() != Some(resource))
        {
            return Err(PortError::NotFound("Background task not found".to_owned()));
        }
        if task.status != BackgroundStatus::Suspended {
            return Err(PortError::Conflict(format!(
                "Background task is {}, not suspended",
                task.status.as_str()
            )));
        }
        if suspended_at.is_some() && suspended_at != task.suspended_at {
            return Err(PortError::Conflict(
                "Background task suspension has changed since it was read".to_owned(),
            ));
        }
        let prepared = self
            .store
            .prepare_resume(scope, id, resume_data.clone(), task.suspended_at)
            .await?;
        self.runner
            .publish_resume(scope, &prepared, &resume_data, task.suspended_at)
            .await?;
        self.store
            .get(scope, id)
            .await?
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))
    }

    pub async fn stream(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        mut filter: TaskStreamFilter,
    ) -> Result<
        impl futures_util::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>
        + use<>,
        PortError,
    > {
        principal.require(READ_BACKGROUND_TASKS)?;
        filter.resource_id = Self::resource_scope(principal, filter.resource_id.as_deref())?;
        filter.all_resources = principal.resource_id.is_none();
        let live = self.events.subscribe(scope, &filter).await?;
        let snapshot = self.store.snapshot(scope, &filter).await?;
        let stream = async_stream::stream! {
            let mut live = tokio_stream::wrappers::ReceiverStream::new(live);
            let mut snapshot = snapshot.into_iter();
            let mut superseded = std::collections::HashSet::new();
            let mut snapshot_pending = true;
            loop {
                tokio::select! {
                    event = live.next() => {
                        match event {
                            Some(Ok(event)) => {
                                if snapshot_pending && event.get("type").and_then(Value::as_str) != Some("background-task-output") {
                                    if let Some(id) = event.pointer("/payload/taskId").and_then(Value::as_str) {
                                        superseded.insert(id.to_owned());
                                    }
                                }
                                yield Ok(sse(event));
                            }
                            Some(Err(error)) => yield Ok(sse(serde_json::json!({"type":"background-task-error","payload":{"message":error_message(&error)}}))),
                            None => break,
                        }
                    }
                    next = async { snapshot.next() }, if snapshot_pending => {
                        match next {
                            Some(event) => {
                                let id = event.pointer("/payload/taskId").and_then(Value::as_str);
                                if id.is_none_or(|id| !superseded.contains(id)) {
                                    yield Ok(sse(event));
                                }
                            }
                            None => snapshot_pending = false,
                        }
                    }
                }
            }
            yield Ok(axum::response::sse::Event::default().data("[DONE]"));
        };
        Ok(stream)
    }
}

fn sse(value: Value) -> axum::response::sse::Event {
    axum::response::sse::Event::default()
        .json_data(value)
        .unwrap_or_default()
}

fn error_message(error: &PortError) -> String {
    match error {
        PortError::Forbidden(message)
        | PortError::NotFound(message)
        | PortError::TargetNotFound(message)
        | PortError::Conflict(message)
        | PortError::Invalid(message)
        | PortError::Internal(message) => message.clone(),
    }
}
