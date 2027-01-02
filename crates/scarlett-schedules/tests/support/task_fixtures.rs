use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;
use scarlett_schedules::{events::{snapshot_event, task_event, task_event_matches}, *};

#[derive(Default)]
pub struct TaskState {
    pub tasks: HashMap<(String, uuid::Uuid, String), BackgroundTask>,
}

#[derive(Clone, Default)]
pub struct TaskStore {
    pub state: Arc<Mutex<TaskState>>,
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, PortError> {
    mutex
        .lock()
        .map_err(|_| PortError::Internal("memory store lock poisoned".to_owned()))
}

fn key(scope: &ProjectScope, id: &str) -> (String, uuid::Uuid, String) {
    (scope.org.clone(), scope.project, id.to_owned())
}

fn task_matches(task: &BackgroundTask, filter: &TaskFilter) -> bool {
    if filter.task_id.as_deref().is_some_and(|id| task.id != id) {
        return false;
    }
    if filter
        .agent_id
        .as_deref()
        .is_some_and(|id| task.agent_id != id)
    {
        return false;
    }
    if filter.run_id.as_deref().is_some_and(|id| task.run_id != id) {
        return false;
    }
    if filter
        .thread_id
        .as_deref()
        .is_some_and(|id| task.thread_id.as_deref() != Some(id))
    {
        return false;
    }
    if filter
        .resource_id
        .as_deref()
        .is_some_and(|id| task.resource_id.as_deref() != Some(id))
    {
        return false;
    }
    if filter
        .tool_name
        .as_deref()
        .is_some_and(|name| task.tool_name != name)
    {
        return false;
    }
    if filter
        .tool_call_id
        .as_deref()
        .is_some_and(|id| task.tool_call_id != id)
    {
        return false;
    }
    if filter.status.is_some_and(|status| task.status != status) {
        return false;
    }
    let date = match filter.date_filter_by {
        TaskDateColumn::CreatedAt => Some(task.created_at),
        TaskDateColumn::StartedAt => task.started_at,
        TaskDateColumn::SuspendedAt => task.suspended_at,
        TaskDateColumn::CompletedAt => task.completed_at,
    };
    if filter
        .from_date
        .zip(date)
        .is_some_and(|(from, date)| date < from)
    {
        return false;
    }
    if filter
        .to_date
        .zip(date)
        .is_some_and(|(to, date)| date >= to)
    {
        return false;
    }
    true
}

fn task_date(task: &BackgroundTask, column: TaskDateColumn) -> i64 {
    match column {
        TaskDateColumn::CreatedAt => task.created_at,
        TaskDateColumn::StartedAt => task.started_at.unwrap_or(0),
        TaskDateColumn::SuspendedAt => task.suspended_at.unwrap_or(0),
        TaskDateColumn::CompletedAt => task.completed_at.unwrap_or(0),
    }
}

#[async_trait]
impl BackgroundTaskStore for TaskStore {
    async fn list(&self, scope: &ProjectScope, filter: &TaskFilter) -> Result<TaskPage, PortError> {
        let state = lock(&self.state)?;
        let mut tasks = state
            .tasks
            .values()
            .filter(|task| {
                task.org == scope.org && task.project == scope.project && task_matches(task, filter)
            })
            .cloned()
            .collect::<Vec<_>>();
        tasks.sort_by_key(|task| task_date(task, filter.order_by));
        if filter.descending {
            tasks.reverse();
        }
        let total = tasks.len() as u64;
        if let Some(per_page) = filter.per_page {
            let page = filter.page.unwrap_or(0) as usize;
            let start = page.saturating_mul(per_page as usize);
            tasks = tasks
                .into_iter()
                .skip(start)
                .take(per_page as usize)
                .collect();
        }
        Ok(TaskPage { tasks, total })
    }

    async fn get(
        &self,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<Option<BackgroundTask>, PortError> {
        Ok(lock(&self.state)?.tasks.get(&key(scope, id)).cloned())
    }

    async fn snapshot(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<Vec<Value>, PortError> {
        let state = lock(&self.state)?;
        let mut tasks = state
            .tasks
            .values()
            .filter(|task| {
                task.org == scope.org
                    && task.project == scope.project
                    && matches!(
                        task.status,
                        BackgroundStatus::Running | BackgroundStatus::Suspended
                    )
                    && filter.task_id.as_deref().is_none_or(|id| task.id == id)
                    && filter
                        .agent_id
                        .as_deref()
                        .is_none_or(|id| task.agent_id == id)
                    && filter.run_id.as_deref().is_none_or(|id| task.run_id == id)
                    && filter
                        .thread_id
                        .as_deref()
                        .is_none_or(|id| task.thread_id.as_deref() == Some(id))
                    && (filter.all_resources
                        || filter
                            .resource_id
                            .as_deref()
                            .is_none_or(|id| task.resource_id.as_deref() == Some(id)))
            })
            .collect::<Vec<_>>();
        tasks.sort_by_key(|task| task.created_at);
        Ok(tasks.into_iter().map(snapshot_event).collect())
    }
}

#[derive(Clone)]
pub struct MemoryRunner {
    pub store: TaskStore,
    pub now_ms: i64,
    pub publications: Arc<Mutex<Vec<Value>>>,
}

impl MemoryRunner {
    pub fn new(store: TaskStore, now_ms: i64) -> Self {
        Self {
            store,
            now_ms,
            publications: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl BackgroundTaskRunner for MemoryRunner {
    async fn resume(
        &self,
        scope: &ProjectScope,
        id: &str,
        resume_data: Value,
        suspended_at: Option<i64>,
    ) -> Result<BackgroundTask, PortError> {
        let mut publications = lock(&self.publications)?;
        let mut state = lock(&self.store.state)?;
        let key = key(scope, id);
        let current = state
            .tasks
            .get(&key)
            .cloned()
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))?;
        let token = match (current.status, suspended_at) {
            (BackgroundStatus::Suspended, token) => token.or(current.suspended_at),
            (_, None) => match current.resume_token {
                Some(token) => token,
                None => suspended_at,
            },
            (_, token) => token,
        };
        if current.resume_token == Some(token) {
            return Ok(current);
        }
        if current.status != BackgroundStatus::Suspended {
            return Err(PortError::Conflict(format!(
                "Background task is {}, not suspended",
                current.status.as_str()
            )));
        }
        if current.suspended_at != token {
            return Err(PortError::Conflict(
                "Background task suspension has changed since it was read".to_owned(),
            ));
        }
        let current = state
            .tasks
            .get_mut(&key)
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))?;
        current.status = BackgroundStatus::Running;
        current.started_at = Some(self.now_ms);
        current.suspended_at = None;
        current.suspend_payload = None;
        current.resume_data = Some(resume_data);
        current.resume_token = Some(token);
        let event = task_event(current, "background-task-resumed");
        let current = current.clone();
        drop(state);
        publications.push(event);
        Ok(current)
    }
}

#[derive(Clone)]
struct MemorySubscriber {
    scope: ProjectScope,
    filter: TaskStreamFilter,
    sender: tokio::sync::mpsc::Sender<Result<Value, PortError>>,
}

#[derive(Clone, Default)]
pub struct MemoryEvents {
    subscribers: Arc<Mutex<Vec<MemorySubscriber>>>,
}

#[async_trait]
impl TaskEvents for MemoryEvents {
    async fn subscribe(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<TaskEventStream, PortError> {
        let (sender, receiver) = tokio::sync::mpsc::channel(64);
        lock(&self.subscribers)?.push(MemorySubscriber {
            scope: scope.clone(),
            filter: filter.clone(),
            sender,
        });
        Ok(TaskEventStream::buffered(receiver))
    }
}

impl MemoryEvents {
    pub async fn publish(&self, scope: &ProjectScope, event: Value) -> Result<(), PortError> {
        let subscribers = lock(&self.subscribers)?.clone();
        for subscriber in subscribers {
            if subscriber.scope == *scope
                && task_event_matches(&event, &subscriber.filter)
                && subscriber.sender.send(Ok(event.clone())).await.is_err()
            {
                lock(&self.subscribers)?
                    .retain(|current| !current.sender.same_channel(&subscriber.sender));
            }
        }
        Ok(())
    }
}

pub fn suspended_task(id: &str, project: uuid::Uuid, resource_id: Option<&str>) -> BackgroundTask {
    BackgroundTask {
        id: id.to_owned(),
        org: "org".to_owned(),
        project,
        status: BackgroundStatus::Suspended,
        tool_name: "build".to_owned(),
        tool_call_id: "call".to_owned(),
        args: serde_json::json!({}),
        agent_id: "agent".to_owned(),
        thread_id: None,
        resource_id: resource_id.map(str::to_owned),
        run_id: "run".to_owned(),
        result: None,
        error: None,
        created_at: 1,
        started_at: Some(1),
        completed_at: None,
        retry_count: 0,
        max_retries: 0,
        timeout_ms: 5000,
        suspend_payload: Some(serde_json::json!({"question":"ok?"})),
        suspended_at: Some(2),
        resume_data: None,
        resume_token: None,
    }
}
