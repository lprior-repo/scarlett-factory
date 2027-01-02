use super::catalogue::{Execution, Invoker, TOO_LARGE, WorkflowStart, segment};
use super::project::Scope;
use super::protocol::RpcError;
use super::registry::ID;
use super::{StatusCode, Value, json};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use futures_util::stream::{self, StreamExt, TryStreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use scarlett_runtime::pg::mcp_server::{
    NewTask, StoredTask, TaskFilter, TaskStatus, cancel_task, insert_task, list_tasks,
    record_start_error, record_started, renew_lease,
};
use sha2::{Digest, Sha256};

pub(super) const SURFACE: &str = "start_workflow";
pub(super) const DEFAULT_LIMIT: i64 = 50;
const TTL_MS: i64 = 86_400_000;
const DETAIL_READS: usize = 8;
const EARLY_MS: i64 = 60_000;
const LEASE_MS: i64 = 30_000;
const RENEW_MS: u64 = 10_000;

#[derive(Debug)]
pub(super) enum TaskError {
    NotFound,
    InvalidResponse,
    Internal,
}

impl TaskError {
    fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(%error, "MCP task request failed");
        Self::Internal
    }

    pub(super) fn rest(&self) -> (StatusCode, &'static str) {
        match self {
            Self::NotFound => (StatusCode::NOT_FOUND, "Task not found"),
            Self::InvalidResponse => (StatusCode::BAD_REQUEST, "Invalid input response"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "Task request failed"),
        }
    }

    pub(super) fn rpc(&self) -> RpcError {
        let code = match self {
            Self::NotFound | Self::InvalidResponse => -32602,
            Self::Internal => -32603,
        };
        RpcError::new(code, self.rest().1)
    }
}

pub(in crate::units) fn hash(text: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(text))
}

pub(super) fn surfaces() -> Value {
    json!([{
        "name":SURFACE,
        "type":"workflow",
        "mode":"always",
        "recover":true,
        "required":false,
        "ttlMs":TTL_MS
    }])
}

struct InputRequest {
    key: String,
    step: Value,
    body: Value,
}

fn input_request(task: &StoredTask, run: &Value) -> Option<InputRequest> {
    let (id, step) = run["steps"]
        .as_object()?
        .iter()
        .find(|(_, step)| step["status"] == "suspended")?;
    let payload = &step["suspendPayload"];
    let mut path = vec![Value::String(id.clone())];
    if let Some(nested) = payload["__workflow_meta"]["path"].as_array() {
        path.extend(nested.iter().cloned());
    }
    let message = payload["message"].as_str().map_or_else(
        || format!("\"{}\" needs more input", task.surface),
        str::to_owned,
    );
    Some(InputRequest {
        key: hash(&format!(
            "{}:{}",
            Value::Array(path.clone()),
            step["suspendedAt"]
        )),
        step: Value::Array(path),
        body: json!({
            "method":"elicitation/create",
            "params":{"message":message,"requestedSchema":{"type":"object","properties":{}}}
        }),
    })
}

fn outcome(task: &StoredTask, run: &Value) -> Option<(&'static str, Value)> {
    match task.status {
        TaskStatus::Completed => {
            let (text, failed) = match run {
                Value::Null => (TOO_LARGE.to_owned(), true),
                run => (
                    json!({
                        "status":run["status"],
                        "input":run["payload"],
                        "steps":run["steps"],
                        "result":run["result"]
                    })
                    .to_string(),
                    false,
                ),
            };
            Some((
                "result",
                json!({"content":[{"type":"text","text":text}],"isError":failed}),
            ))
        }
        TaskStatus::Failed => {
            let message = task
                .failure
                .as_deref()
                .or_else(|| run["error"]["message"].as_str())
                .or_else(|| run["error"].as_str())
                .unwrap_or("The workflow run failed");
            Some(("error", json!({"code":-32603,"message":message})))
        }
        TaskStatus::InputRequired => input_request(task, run)
            .map(|request| ("inputRequests", json!({(request.key):request.body}))),
        TaskStatus::Working | TaskStatus::Cancelled => None,
    }
}

fn summary(task: &StoredTask, run: &Value) -> Value {
    let mut body = json!({
        "taskKey":task.task_key,
        "surface":task.surface,
        "status":task.status.as_str(),
        "createdAt":task.created_at,
        "lastUpdatedAt":task.last_updated_at,
        "expiresAt":task.expires_at,
        "principalKey":task.principal_key
    });
    if let Some(label) = &task.client_label {
        body["clientLabel"] = json!(label);
    }
    if let Some((field, value)) = outcome(task, run) {
        body[field] = value;
    }
    body
}

fn wire(task_id: &str, task: &StoredTask) -> Value {
    json!({
        "taskId":task_id,
        "status":task.status.as_str(),
        "createdAt":task.created_at,
        "lastUpdatedAt":task.last_updated_at,
        "ttlMs":task.ttl_ms,
        "pollIntervalMs":if task.age_ms < EARLY_MS { 2000 } else { 5000 }
    })
}

#[derive(Clone)]
pub(super) struct Tasks {
    pub(super) scope: Scope,
    pub(super) invoker: Invoker,
    pub(super) principal: String,
}

impl Tasks {
    async fn run(&self, task: &StoredTask) -> Result<Value, TaskError> {
        let unread = match task.status {
            TaskStatus::Working | TaskStatus::Cancelled => true,
            TaskStatus::Failed => task.failure.is_some(),
            TaskStatus::Completed | TaskStatus::InputRequired => false,
        };
        if unread {
            return Ok(Value::Null);
        }
        let path = format!(
            "/api/workflows/{}/runs/{}",
            segment(&task.workflow_name),
            segment(&task.run_id)
        );
        match self.invoker.invoke(path, None).await {
            Ok(Execution::Success(run)) => Ok(run),
            Ok(Execution::Failure(error)) => Err(TaskError::internal(error)),
            Ok(Execution::UnknownTool) => Err(TaskError::Internal),
            Err((_, message)) if message == TOO_LARGE => Ok(Value::Null),
            Err((_, message)) => Err(TaskError::internal(message)),
        }
    }

    async fn stored(&self, filter: &TaskFilter<'_>) -> Result<Vec<StoredTask>, TaskError> {
        list_tasks(&self.scope.pool, self.scope.project.key(), ID, filter)
            .await
            .map_err(TaskError::internal)
    }

    async fn one(&self, key: &str) -> Result<StoredTask, TaskError> {
        let owner = hash(&self.principal);
        self.stored(&TaskFilter {
            limit: 1,
            task_key: Some(key),
            principal_key: Some(owner.as_str()),
            ..TaskFilter::default()
        })
        .await?
        .pop()
        .ok_or(TaskError::NotFound)
    }

    pub(super) async fn list(&self, mut filter: TaskFilter<'_>) -> Result<Value, TaskError> {
        let owner = hash(&self.principal);
        filter.principal_key = Some(owner.as_str());
        let limit = usize::try_from(filter.limit).unwrap_or_default();
        filter.limit = filter.limit.saturating_add(1);
        let mut stored = self.stored(&filter).await?;
        let more = stored.len() > limit;
        stored.truncate(limit);
        let next = stored
            .last()
            .filter(|_| more)
            .map(|task| task.task_key.clone());
        let tasks = stream::iter(stored)
            .map(|task| async move {
                let run = self.run(&task).await?;
                Ok::<_, TaskError>(summary(&task, &run))
            })
            .buffered(DETAIL_READS)
            .try_collect::<Vec<_>>()
            .await?;
        let mut body = json!({"surfaces":surfaces(),"tasks":tasks});
        if let Some(next) = next {
            body["nextCursor"] = Value::String(next);
        }
        Ok(body)
    }

    pub(super) async fn find(&self, task_id: &str) -> Result<Value, TaskError> {
        let task = self.one(&hash(task_id)).await?;
        let run = self.run(&task).await?;
        Ok(json!({"task":summary(&task, &run)}))
    }

    pub(super) async fn get(&self, task_id: &str) -> Result<Value, TaskError> {
        let task = self.one(&hash(task_id)).await?;
        let run = self.run(&task).await?;
        let mut body = wire(task_id, &task);
        if let Some((field, value)) = outcome(&task, &run) {
            body[field] = value;
        }
        Ok(body)
    }

    pub(super) async fn owned(&self, task_id: &str) -> Result<String, TaskError> {
        let task = self.one(&hash(task_id)).await?;
        Ok(task.task_key)
    }

    pub(super) async fn cancel(&self, key: &str) -> Result<(), TaskError> {
        self.one(key).await?;
        let (workflow, run) = cancel_task(&self.scope.pool, self.scope.project.key(), ID, key)
            .await
            .map_err(TaskError::internal)?
            .ok_or(TaskError::NotFound)?;
        let path = format!(
            "/api/workflows/{}/runs/{}/cancel",
            segment(&workflow),
            segment(&run)
        );
        if let Some(error) = refusal(self.invoker.invoke(path, Some(json!({}))).await) {
            tracing::warn!(%error, workflow, run, "cancelled MCP task left its workflow run active");
        }
        Ok(())
    }

    pub(super) async fn answer(&self, key: &str, responses: &Value) -> Result<(), TaskError> {
        let task = self.one(key).await?;
        if task.status != TaskStatus::InputRequired {
            return Err(TaskError::NotFound);
        }
        let run = self.run(&task).await?;
        let Some(request) = input_request(&task, &run) else {
            return Err(TaskError::NotFound);
        };
        let Some(response) = responses.get(&request.key) else {
            return Ok(());
        };
        match response["action"].as_str() {
            Some("accept") => {
                let path = format!(
                    "/api/workflows/{}/resume?runId={}",
                    segment(&task.workflow_name),
                    segment(&task.run_id)
                );
                let data = response.get("content").cloned().unwrap_or(json!({}));
                let body = json!({"step":request.step,"resumeData":data});
                match refusal(self.invoker.invoke(path, Some(body)).await) {
                    Some(error) => Err(TaskError::internal(error)),
                    None => Ok(()),
                }
            }
            Some("decline" | "cancel") => self.cancel(key).await,
            _ => Err(TaskError::InvalidResponse),
        }
    }

    pub(super) async fn create(
        &self,
        start: WorkflowStart,
    ) -> Result<Result<Value, String>, TaskError> {
        let run_id = uuid::Uuid::new_v4().to_string();
        let base = format!("/api/workflows/{}", segment(&start.workflow_id));
        let created = self
            .invoker
            .invoke(format!("{base}/create-run?runId={run_id}"), Some(json!({})))
            .await;
        if let Some(error) = refusal(created) {
            return Ok(Err(error));
        }
        let mut secret = [0_u8; 24];
        SystemRandom::new()
            .fill(&mut secret)
            .map_err(TaskError::internal)?;
        let task_id = BASE64_URL_SAFE_NO_PAD.encode(secret);
        let key = hash(&task_id);
        insert_task(
            &self.scope.pool,
            self.scope.project.key(),
            &NewTask {
                task_key: &key,
                server_id: ID,
                surface: SURFACE,
                workflow_name: &start.workflow_id,
                run_id: &run_id,
                principal_key: &hash(&self.principal),
                client_label: Some(&self.principal),
                ttl_ms: TTL_MS,
                owner_id: crate::server_process::owner_id(),
                lease_ms: LEASE_MS,
            },
        )
        .await
        .map_err(TaskError::internal)?;
        let task = self.one(&key).await?;
        let tasks = self.clone();
        let path = format!("{base}/start?runId={run_id}");
        crate::units::background_tasks::spawn(async move {
            let scope = &tasks.scope;
            let owner = crate::server_process::owner_id();
            let start = tasks.invoker.invoke(path, Some(start.body));
            tokio::pin!(start);
            let mut renew = tokio::time::interval(std::time::Duration::from_millis(RENEW_MS));
            renew.tick().await;
            let reply = loop {
                tokio::select! {
                    reply = &mut start => break reply,
                    _ = renew.tick() => {
                        match renew_lease(&scope.pool, scope.project.key(), &key, owner, LEASE_MS).await {
                            Ok(true) => {}
                            Ok(false) => return,
                            Err(error) => {
                                tracing::warn!(%error, run_id, "MCP task start lease renewal failed");
                            }
                        }
                    }
                }
            };
            let Some(error) = refusal(reply) else {
                if let Err(error) = record_started(&scope.pool, scope.project.key(), &key).await {
                    tracing::error!(%error, run_id, "MCP task start was not recorded");
                }
                return;
            };
            if let Err(error) =
                record_start_error(&scope.pool, scope.project.key(), &key, &error).await
            {
                tracing::error!(%error, run_id, "MCP task start failure was not recorded");
            }
        });
        let mut body = wire(&task_id, &task);
        body["resultType"] = json!("task");
        Ok(Ok(body))
    }
}

fn refusal(reply: Result<Execution, (i64, String)>) -> Option<String> {
    match reply {
        Ok(Execution::Success(_)) => None,
        Ok(Execution::Failure(body)) => Some(
            serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|body| body["error"].as_str().map(str::to_owned))
                .unwrap_or(body),
        ),
        Ok(Execution::UnknownTool) => Some("Unknown tool".to_owned()),
        Err((_, message)) => (message != TOO_LARGE).then_some(message),
    }
}
