use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};

use crate::domain::{BackgroundStatus, BackgroundTask};
use crate::ports::*;
use crate::postgres::PostgresStore;

pub const BACKGROUND_TASK_CHANNEL: &str = "scarlett_background_tasks";
const EVENT_CAPACITY: usize = 64;

pub fn task_event(task: &BackgroundTask, kind: &str) -> Value {
    let mut payload = serde_json::json!({
        "taskId": task.id,
        "toolName": task.tool_name,
        "toolCallId": task.tool_call_id,
        "agentId": task.agent_id,
        "runId": task.run_id,
        "threadId": task.thread_id,
        "resourceId": task.resource_id,
        "args": task.args,
    });
    match kind {
        "background-task-running" => payload["startedAt"] = Value::from(task.started_at),
        "background-task-resumed" => {
            payload["resumeData"] = task.resume_data.clone().unwrap_or(Value::Null);
            payload["suspendedAt"] = Value::from(task.resume_token.flatten());
        }
        "background-task-completed" => {
            payload["result"] = task.result.clone().unwrap_or(Value::Null);
            payload["completedAt"] = Value::from(task.completed_at);
        }
        "background-task-failed" => {
            payload["error"] = task.error.clone().unwrap_or(Value::Null);
            payload["completedAt"] = Value::from(task.completed_at);
        }
        "background-task-cancelled" => {
            payload["completedAt"] = Value::from(task.completed_at);
        }
        "background-task-suspended" => {
            payload["suspendPayload"] = task.suspend_payload.clone().unwrap_or(Value::Null);
            payload["suspendedAt"] = Value::from(task.suspended_at);
        }
        _ => {}
    }
    serde_json::json!({"type":kind,"payload":payload})
}

pub fn snapshot_event(task: &BackgroundTask) -> Value {
    let kind = if task.status == BackgroundStatus::Suspended {
        "background-task-suspended"
    } else {
        "background-task-running"
    };
    task_event(task, kind)
}

fn event_field<'a>(event: &'a Value, field: &str) -> Option<&'a str> {
    event
        .pointer(&format!("/payload/{field}"))
        .or_else(|| event.get(field))
        .and_then(Value::as_str)
}

pub fn task_event_matches(event: &Value, filter: &TaskStreamFilter) -> bool {
    filter
        .task_id
        .as_deref()
        .is_none_or(|id| event_field(event, "taskId") == Some(id))
        && filter
            .agent_id
            .as_deref()
            .is_none_or(|id| event_field(event, "agentId") == Some(id))
        && filter
            .run_id
            .as_deref()
            .is_none_or(|id| event_field(event, "runId") == Some(id))
        && filter
            .thread_id
            .as_deref()
            .is_none_or(|id| event_field(event, "threadId") == Some(id))
        && (filter.all_resources
            || filter
                .resource_id
                .as_deref()
                .is_none_or(|id| event_field(event, "resourceId") == Some(id)))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskNotification {
    pub org_id: String,
    pub project_id: uuid::Uuid,
    pub task_id: String,
    pub kind: String,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub suspended_at: Option<i64>,
}

struct Broker {
    sender: tokio::sync::broadcast::Sender<Result<TaskNotification, PortError>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    failed: AtomicBool,
}

impl Broker {
    async fn connect(pool: &PgPool) -> Result<Arc<Self>, PortError> {
        let listener_pool = PgPoolOptions::new()
            .max_connections(1)
            .max_lifetime(None)
            .idle_timeout(None)
            .connect_with((*pool.connect_options()).clone())
            .await
            .map_err(internal)?;
        let mut listener = PgListener::connect_with(&listener_pool)
            .await
            .map_err(internal)?;
        listener.eager_reconnect(false);
        listener
            .listen(BACKGROUND_TASK_CHANNEL)
            .await
            .map_err(internal)?;
        let (sender, _) = tokio::sync::broadcast::channel(EVENT_CAPACITY);
        let broker = Arc::new(Self {
            sender: sender.clone(),
            task: Mutex::new(None),
            failed: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&broker);
        let task = tokio::spawn(async move {
            loop {
                match listener.try_recv().await {
                    Ok(Some(notification)) => {
                        let event = serde_json::from_str(notification.payload())
                            .map_err(|error| PortError::Internal(error.to_string()));
                        let failed = event.is_err();
                        let _ = sender.send(event);
                        if failed {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = sender.send(Err(PortError::Internal(
                            "background task event listener disconnected".to_owned(),
                        )));
                        break;
                    }
                    Err(error) => {
                        let _ = sender.send(Err(internal(error)));
                        break;
                    }
                }
            }
            listener_pool.close().await;
            if let Some(broker) = weak.upgrade() {
                broker.failed.store(true, Ordering::Release);
            }
        });
        if let Ok(mut slot) = broker.task.lock() {
            *slot = Some(task);
        } else {
            task.abort();
            return Err(PortError::Internal(
                "background task event broker lock poisoned".to_owned(),
            ));
        }
        Ok(broker)
    }

    fn subscribe(
        &self,
    ) -> Result<tokio::sync::broadcast::Receiver<Result<TaskNotification, PortError>>, PortError>
    {
        if self.failed.load(Ordering::Acquire) {
            return Err(PortError::Internal(
                "background task event listener stopped".to_owned(),
            ));
        }
        Ok(self.sender.subscribe())
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        if let Ok(task) = self.task.get_mut()
            && let Some(task) = task.as_ref()
        {
            task.abort();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DatabaseKey {
    host: String,
    port: u16,
    user: String,
    database: String,
}

impl DatabaseKey {
    fn new(pool: &PgPool) -> Self {
        let options = pool.connect_options();
        Self {
            host: options.get_host().to_owned(),
            port: options.get_port(),
            user: options.get_username().to_owned(),
            database: options.get_database().unwrap_or_default().to_owned(),
        }
    }
}

static REGISTRY: LazyLock<tokio::sync::Mutex<HashMap<DatabaseKey, Weak<Broker>>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

async fn broker(pool: &PgPool) -> Result<Arc<Broker>, PortError> {
    let key = DatabaseKey::new(pool);
    if let Some(broker) = REGISTRY.lock().await.get(&key).and_then(Weak::upgrade) {
        return Ok(broker);
    }
    let connected = Broker::connect(pool).await?;
    let mut registry = REGISTRY.lock().await;
    if let Some(broker) = registry.get(&key).and_then(Weak::upgrade) {
        return Ok(broker);
    }
    registry.insert(key, Arc::downgrade(&connected));
    Ok(connected)
}

fn internal(error: impl std::fmt::Display) -> PortError {
    PortError::Internal(error.to_string())
}

#[derive(Clone)]
pub struct PostgresTaskEvents {
    pool: PgPool,
}

impl PostgresTaskEvents {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl TaskEvents for PostgresTaskEvents {
    async fn subscribe(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<TaskEventStream, PortError> {
        let broker = broker(&self.pool).await?;
        let mut notifications = broker.subscribe()?;
        let (sender, receiver) = tokio::sync::mpsc::channel(EVENT_CAPACITY);
        let store = PostgresStore::new(self.pool.clone());
        let scope = scope.clone();
        let filter = filter.clone();
        let worker_broker = broker.clone();
        tokio::spawn(async move {
            let _broker = worker_broker;
            loop {
                tokio::select! {
                    biased;
                    _ = sender.closed() => break,
                    notification = notifications.recv() => {
                        match notification {
                            Ok(Ok(notification)) => {
                                if notification.org_id != scope.org || notification.project_id != scope.project {
                                    continue;
                                }
                                let event = match store.event(&scope, &notification).await {
                                    Ok(Some(event)) => event,
                                    Ok(None) => continue,
                                    Err(error) => {
                                        let _ = sender.send(Err(error)).await;
                                        break;
                                    }
                                };
                                if !task_event_matches(&event, &filter) {
                                    continue;
                                }
                                if sender.send(Ok(event)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(Err(error)) => {
                                let _ = sender.send(Err(error)).await;
                                break;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                let _ = sender.send(Err(PortError::Internal(
                                    "background task event subscriber lagged".to_owned(),
                                ))).await;
                                break;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
        Ok(TaskEventStream::owned(receiver, broker))
    }
}

pub fn apply_notification_time(event: &mut Value, notification: &TaskNotification) {
    let field = match notification.kind.as_str() {
        "background-task-running" => ("startedAt", notification.started_at),
        "background-task-completed" | "background-task-failed" | "background-task-cancelled" => {
            ("completedAt", notification.completed_at)
        }
        "background-task-resumed" | "background-task-suspended" => {
            ("suspendedAt", notification.suspended_at)
        }
        _ => return,
    };
    event["payload"][field.0] = field.1.map_or(Value::Null, Value::from);
}
