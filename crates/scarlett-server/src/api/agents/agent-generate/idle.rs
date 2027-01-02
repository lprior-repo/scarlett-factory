use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, Utc};
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use uuid::Uuid;

use super::{execute, queue::Generation};

const DEFAULT_IDLE: Duration = Duration::from_secs(300);
const MAX_IDLE: Duration = Duration::from_secs(300);
const TOTAL_WAIT: Duration = Duration::from_secs(600);
const QUERY_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);
const MAX_TASKS: i64 = 32;
const MAX_CONTINUATIONS: usize = 16;
const MAX_TASK_ROW_BYTES: i64 = 262_144;
const MAX_PARTIAL_FRAME: usize = 262_144;

#[derive(Debug)]
struct TaskState {
    id: String,
    status: String,
    tool_name: String,
    tool_call_id: String,
    agent_id: String,
    run_id: String,
    args: Option<Value>,
    result: Option<Value>,
    error: Option<Value>,
    suspend_payload: Option<Value>,
    started_at: Option<DateTime<Utc>>,
    suspended_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

impl TaskState {
    fn event(&self, kind: &str) -> Value {
        let mut payload = json!({
            "taskId": self.id,
            "toolName": self.tool_name,
            "toolCallId": self.tool_call_id,
            "agentId": self.agent_id,
            "runId": self.run_id
        });
        match kind {
            "background-task-running" | "background-task-resumed" => {
                if let Some(at) = self.started_at {
                    payload["startedAt"] = json!(at.to_rfc3339());
                }
                if let Some(args) = &self.args {
                    payload["args"] = args.clone();
                }
            }
            "background-task-completed" => {
                if let Some(at) = self.completed_at {
                    payload["completedAt"] = json!(at.to_rfc3339());
                }
                if let Some(result) = &self.result {
                    payload["result"] = result.clone();
                }
            }
            "background-task-failed" => {
                if let Some(at) = self.completed_at {
                    payload["completedAt"] = json!(at.to_rfc3339());
                }
                if let Some(error) = &self.error {
                    payload["error"] = error.clone();
                }
            }
            "background-task-cancelled" => {
                if let Some(at) = self.completed_at {
                    payload["completedAt"] = json!(at.to_rfc3339());
                }
            }
            "background-task-suspended" => {
                if let Some(at) = self.suspended_at {
                    payload["suspendedAt"] = json!(at.to_rfc3339());
                }
                if let Some(suspend_payload) = &self.suspend_payload {
                    payload["suspendPayload"] = suspend_payload.clone();
                }
                if let Some(args) = &self.args {
                    payload["args"] = args.clone();
                }
            }
            _ => {}
        }
        json!({"type":kind,"payload":payload})
    }

    fn terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "timed_out" | "cancelled" | "suspended"
        )
    }

    fn pending(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "running")
    }
}

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, axum::Error>> + Send>>;

struct Relay {
    upstream: ByteStream,
    pool: PgPool,
    scope: scarlett_runtime::pg::memory_api::MemoryScope,
    agent_id: String,
    task_run_id: String,
    continuation: Option<Generation>,
    continuation_checked: HashSet<String>,
    continuation_count: usize,
    thread_id: Option<String>,
    resource_id: Option<String>,
    idle_limit: Duration,
    idle_deadline: Option<Instant>,
    hard_deadline: Instant,
    buffer: Vec<u8>,
    current: HashMap<String, String>,
    sent: HashSet<(String, String)>,
    settled: HashSet<String>,
    initial_done: bool,
    ended: bool,
}

pub(super) async fn handle(
    mut job: Generation,
    reservation: Option<super::approval::Reservation>,
) -> Response {
    let idle_limit = match validate_idle_body(&job.input, &job.headers) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let run_id = job.run_id.clone();
    let memory_scope = job.scope.clone();
    let continuation = job.input.get("memory").map(|_| clone_generation(&job));
    let agent_id = job.agent_id.clone();
    let pool = job.storage.pool.clone();
    let (thread_id, resource_id) = scope(&job.input);
    if let Some(body) = job.input.as_object_mut() {
        body.shift_remove("maxIdleMs");
        body.shift_remove("untilIdle");
    }
    let response = execute(job, None, reservation).await;
    if response.status() != StatusCode::OK
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| {
                value
                    .to_str()
                    .ok()
                    .is_some_and(|value| value.starts_with("text/event-stream"))
            })
    {
        return response;
    }
    let (parts, body) = response.into_parts();
    let state = Relay {
        upstream: Box::pin(body.into_data_stream()),
        pool,
        scope: memory_scope,
        agent_id,
        task_run_id: run_id,
        continuation,
        continuation_checked: HashSet::new(),
        continuation_count: 0,
        thread_id,
        resource_id,
        idle_limit,
        idle_deadline: None,
        hard_deadline: Instant::now() + TOTAL_WAIT,
        buffer: Vec::new(),
        current: HashMap::new(),
        sent: HashSet::new(),
        settled: HashSet::new(),
        initial_done: false,
        ended: false,
    };
    let output = futures_util::stream::unfold(state, |mut state| async move {
        state.next().await.map(|item| (item, state))
    });
    Response::from_parts(parts, Body::from_stream(output))
}

impl Relay {
    async fn next(&mut self) -> Option<Result<Bytes, axum::Error>> {
        loop {
            if self.ended {
                return None;
            }
            if !self.initial_done {
                match self.upstream.next().await {
                    Some(Ok(bytes)) => match self.consume_initial(&bytes) {
                        Some(output) => return Some(Ok(output)),
                        None => continue,
                    },
                    Some(Err(error)) => {
                        self.ended = true;
                        return Some(Err(error));
                    }
                    None => {
                        if let Some(output) = self.finish_frames() {
                            self.initial_done = true;
                            self.idle_deadline = Some(Instant::now() + self.idle_limit);
                            return Some(Ok(output));
                        }
                        self.initial_done = true;
                        self.idle_deadline = Some(Instant::now() + self.idle_limit);
                        continue;
                    }
                }
            }
            let tasks = match read_tasks(
                &self.pool,
                &self.agent_id,
                &self.task_run_id,
                self.resource_id.as_deref(),
                self.thread_id.as_deref(),
            )
            .await
            {
                Ok(tasks) => tasks,
                Err(error) => {
                    tracing::warn!(%error, "Could not read scoped background tasks for idle stream");
                    self.ended = true;
                    return Some(Err(axum::Error::new(error)));
                }
            };
            let mut pending = false;
            let mut terminal = Vec::new();
            for task in tasks {
                pending |= task.pending();
                let is_terminal = task.terminal();
                if !self.settled.contains(&task.id) {
                    let kinds =
                        transition(self.current.get(&task.id).map(String::as_str), &task.status);
                    self.current.insert(task.id.clone(), task.status.clone());
                    for kind in kinds {
                        if self.sent.insert((task.id.clone(), kind.to_owned())) {
                            if is_terminal {
                                self.settled.insert(task.id.clone());
                            }
                            self.reset_idle();
                            return Some(Ok(frame(&task.event(kind))));
                        }
                    }
                }
                if is_terminal {
                    terminal.push(task);
                }
            }
            if !pending
                && !terminal.is_empty()
                && self.continuation.is_some()
                && let Some(output) = self.continue_reconciled(terminal).await
            {
                return Some(output);
            }
            if !pending
                || Instant::now() >= self.hard_deadline
                || self
                    .idle_deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
            {
                return self.finish();
            }
            tokio::select! {
                _ = sleep(POLL) => {},
                _ = sleep_until(self.idle_deadline.unwrap_or(self.hard_deadline)) => return self.finish(),
                _ = sleep_until(self.hard_deadline) => return self.finish(),
            }
        }
    }

    fn consume_initial(&mut self, bytes: &[u8]) -> Option<Bytes> {
        if self.buffer.len().saturating_add(bytes.len()) > MAX_PARTIAL_FRAME
            && frame_end(bytes).is_none()
        {
            self.ended = true;
            return Some(Bytes::from_static(b"data: {\"type\":\"error\",\"error\":\"stream frame limit exceeded\"}\n\ndata: [DONE]\n\n"));
        }
        self.buffer.extend_from_slice(bytes);
        let mut output = Vec::new();
        while let Some((end, delimiter)) = frame_end(&self.buffer) {
            let frame_bytes = self.buffer.drain(..end + delimiter).collect::<Vec<_>>();
            let frame_text = String::from_utf8_lossy(&frame_bytes);
            self.observe_initial_frame(&frame_text);
            if is_done(&frame_text) {
                continue;
            }
            output.extend_from_slice(&frame_bytes);
        }
        (!output.is_empty()).then(|| Bytes::from(output))
    }

    fn observe_initial_frame(&mut self, text: &str) {
        let data = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n");
        let Ok(event) = serde_json::from_str::<Value>(&data) else {
            return;
        };
        let Some(kind) = event
            .get("type")
            .and_then(Value::as_str)
            .filter(|kind| is_task_event(kind))
        else {
            return;
        };
        let Some(payload) = event.get("payload") else {
            return;
        };
        let Some(task_id) = payload.get("taskId").and_then(Value::as_str) else {
            return;
        };
        if payload.get("toolCallId").and_then(Value::as_str).is_none() {
            return;
        }
        self.sent.insert((task_id.to_owned(), kind.to_owned()));
        if matches!(
            kind,
            "background-task-completed"
                | "background-task-failed"
                | "background-task-cancelled"
                | "background-task-suspended"
        ) {
            self.settled.insert(task_id.to_owned());
        }
    }

    fn finish_frames(&mut self) -> Option<Bytes> {
        if self.buffer.is_empty() {
            return None;
        }
        let frame = std::mem::take(&mut self.buffer);
        if is_done(&String::from_utf8_lossy(&frame)) {
            return None;
        }
        Some(Bytes::from(frame))
    }

    async fn continue_reconciled(
        &mut self,
        terminal: Vec<TaskState>,
    ) -> Option<Result<Bytes, axum::Error>> {
        let thread = self.thread_id.as_deref()?;
        let resource = self.resource_id.as_deref()?;
        let messages = match timeout(
            QUERY_WAIT,
            scarlett_runtime::pg::memory_api::list_messages(
                &self.pool,
                &self.scope,
                thread,
                resource,
                0,
                100,
                scarlett_runtime::pg::scarlett_memory::Order::Desc,
            ),
        )
        .await
        {
            Err(_) => {
                self.ended = true;
                return Some(Err(axum::Error::new(sqlx::Error::PoolTimedOut)));
            }
            Ok(Ok(messages)) => messages,
            Ok(Err(error)) => {
                self.ended = true;
                return Some(Err(axum::Error::new(error)));
            }
        };
        let available = messages
            .iter()
            .flat_map(|message| {
                message
                    .pointer("/content/parts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            })
            .filter_map(|part| part.get("toolInvocation"))
            .filter_map(|invocation| {
                invocation
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .map(|id| (id, invocation))
            })
            .collect::<HashMap<_, _>>();
        let ready = terminal
            .into_iter()
            .filter(|task| {
                available
                    .get(task.tool_call_id.as_str())
                    .is_some_and(|invocation| reconciled_result(task, invocation))
            })
            .filter(|task| self.continuation_checked.insert(task.id.clone()))
            .collect::<Vec<_>>();
        if ready.is_empty() {
            return None;
        }
        if self.continuation_count >= MAX_CONTINUATIONS {
            self.ended = true;
            return Some(Err(axum::Error::new(std::io::Error::other(
                "Agent continuation limit exceeded",
            ))));
        }
        let template = self.continuation.as_ref()?;
        let mut job = clone_generation(template);
        let directive = Value::Array(ready.iter().map(|task| json!({"toolCallId":task.tool_call_id,"result":task.result,"error":task.error})).collect()).to_string();
        append_instruction(&mut job.input, &job.agent, continuation_directive(&ready));
        job.input["messages"] = json!([{"role":"user","content":directive}]);
        job.is_stream = true;
        job.run_id = Uuid::new_v4().to_string();
        let next_run_id = job.run_id.clone();
        let response = execute(job, None, None).await;
        if response.status() != StatusCode::OK
            || !response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|value| {
                    value
                        .to_str()
                        .ok()
                        .is_some_and(|value| value.starts_with("text/event-stream"))
                })
        {
            self.ended = true;
            return Some(Err(axum::Error::new(std::io::Error::other(
                "Agent continuation failed",
            ))));
        }
        let (_, body) = response.into_parts();
        self.upstream = Box::pin(body.into_data_stream());
        self.task_run_id = next_run_id;
        self.continuation_count += 1;
        self.initial_done = false;
        self.buffer.clear();
        self.current.clear();
        self.sent.clear();
        self.settled.clear();
        self.idle_deadline = None;
        Some(Ok(Bytes::new()))
    }

    fn reset_idle(&mut self) {
        self.idle_deadline = Some(Instant::now() + self.idle_limit);
    }

    fn finish(&mut self) -> Option<Result<Bytes, axum::Error>> {
        if self.ended {
            return None;
        }
        self.ended = true;
        Some(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
    }
}

fn is_task_event(kind: &str) -> bool {
    matches!(
        kind,
        "background-task-running"
            | "background-task-resumed"
            | "background-task-completed"
            | "background-task-failed"
            | "background-task-cancelled"
            | "background-task-suspended"
    )
}

fn transition(previous: Option<&str>, status: &str) -> Vec<&'static str> {
    match (previous, status) {
        (None, "running") | (Some("pending"), "running") => vec!["background-task-running"],
        (Some("suspended"), "running") => vec!["background-task-resumed"],
        (None, "completed") => vec!["background-task-completed"],
        (None, "failed" | "timed_out") => vec!["background-task-failed"],
        (None, "cancelled") => vec!["background-task-cancelled"],
        (None, "suspended") => vec!["background-task-suspended"],
        (_, "completed") if previous.is_some_and(|value| value != "completed") => {
            vec!["background-task-completed"]
        }
        (_, "failed" | "timed_out")
            if previous.is_some_and(|value| value != "failed" && value != "timed_out") =>
        {
            vec!["background-task-failed"]
        }
        (_, "cancelled") if previous.is_some_and(|value| value != "cancelled") => {
            vec!["background-task-cancelled"]
        }
        (_, "suspended") if previous.is_some_and(|value| value != "suspended") => {
            vec!["background-task-suspended"]
        }
        _ => Vec::new(),
    }
}

async fn read_tasks(
    pool: &PgPool,
    agent_id: &str,
    run_id: &str,
    resource_id: Option<&str>,
    thread_id: Option<&str>,
) -> Result<Vec<TaskState>, sqlx::Error> {
    let query = sqlx::query(
        r#"WITH scoped AS MATERIALIZED (
             SELECT id, status, tool_name, tool_call_id, agent_id, run_id,
                    args, result, error, suspend_payload, "startedAtZ", "suspendedAtZ", "completedAtZ",
                    octet_length(COALESCE(args::text, '') || COALESCE(result::text, '') || COALESCE(error::text, '') || COALESCE(suspend_payload::text, ''))::bigint AS row_bytes
             FROM public.scarlett_background_tasks
             WHERE agent_id = $1 AND run_id = $2
               AND resource_id IS NOT DISTINCT FROM $3
               AND thread_id IS NOT DISTINCT FROM $4
             ORDER BY "createdAtZ" ASC, id ASC LIMIT $6
           )
           SELECT id, status, tool_name, tool_call_id, agent_id, run_id, row_bytes,
                  CASE WHEN row_bytes <= $5 THEN args END AS args,
                  CASE WHEN row_bytes <= $5 THEN result END AS result,
                  CASE WHEN row_bytes <= $5 THEN error END AS error,
                  CASE WHEN row_bytes <= $5 THEN suspend_payload END AS suspend_payload,
                  "startedAtZ", "suspendedAtZ", "completedAtZ"
           FROM scoped"#,
    )
    .bind(agent_id)
    .bind(run_id)
    .bind(resource_id)
    .bind(thread_id)
    .bind(MAX_TASK_ROW_BYTES)
    .bind(MAX_TASKS + 1);
    let rows = timeout(QUERY_WAIT, query.fetch_all(pool))
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??;
    if rows.len() > usize::try_from(MAX_TASKS).unwrap_or(usize::MAX) {
        return Err(sqlx::Error::Protocol(
            "Scoped task count exceeds idle stream limit".to_owned(),
        ));
    }
    rows.into_iter()
        .map(|row| {
            if row.try_get::<i64, _>("row_bytes")? > MAX_TASK_ROW_BYTES {
                return Err(sqlx::Error::Protocol(
                    "Scoped task row exceeds idle stream limit".to_owned(),
                ));
            }
            let json_value = |key: &str| -> Result<Option<Value>, sqlx::Error> {
                row.try_get::<Option<sqlx::types::Json<Value>>, _>(key)
                    .map(|value| value.map(|value| value.0))
            };
            Ok(TaskState {
                id: row.try_get("id")?,
                status: row.try_get("status")?,
                tool_name: row.try_get("tool_name")?,
                tool_call_id: row.try_get("tool_call_id")?,
                agent_id: row.try_get("agent_id")?,
                run_id: row.try_get("run_id")?,
                args: json_value("args")?,
                result: json_value("result")?,
                error: json_value("error")?,
                suspend_payload: json_value("suspend_payload")?,
                started_at: row.try_get("startedAtZ")?,
                suspended_at: row.try_get("suspendedAtZ")?,
                completed_at: row.try_get("completedAtZ")?,
            })
        })
        .collect()
}

fn scope(input: &Value) -> (Option<String>, Option<String>) {
    let memory = input.get("memory");
    let resource = memory
        .and_then(|memory| memory.get("resource"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let thread = memory
        .and_then(|memory| memory.get("thread"))
        .and_then(|thread| {
            thread
                .as_str()
                .or_else(|| thread.get("id").and_then(Value::as_str))
        })
        .map(str::to_owned);
    (thread, resource)
}

fn idle_limit(input: &Value) -> Duration {
    let max_idle = input
        .get("maxIdleMs")
        .or_else(|| input.pointer("/untilIdle/maxIdleMs"))
        .and_then(Value::as_f64)
        .filter(|value| {
            value.is_finite() && *value > 0.0 && value.fract() == 0.0 && *value <= u64::MAX as f64
        })
        .map(|value| Duration::from_millis(value as u64))
        .unwrap_or(DEFAULT_IDLE);
    max_idle.min(MAX_IDLE)
}

fn frame_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let lf = buffer
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|end| (end, 2));
    let crlf = buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|end| (end, 4));
    match (lf, crlf) {
        (Some(left), Some(right)) => Some(if left.0 <= right.0 { left } else { right }),
        (Some(found), None) | (None, Some(found)) => Some(found),
        (None, None) => None,
    }
}

fn is_done(frame: &str) -> bool {
    frame.lines().any(|line| line.trim() == "data: [DONE]")
}

fn frame(event: &Value) -> Bytes {
    let mut output = String::from("data: ");
    output.push_str(&serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned()));
    output.push_str("\n\n");
    Bytes::from(output)
}

fn clone_generation(job: &Generation) -> Generation {
    Generation {
        storage: job.storage.clone(),
        browser: job.browser.clone(),
        browser_scope: job.browser_scope.clone(),
        auth: job.auth.clone(),
        scope: job.scope.clone(),
        judge: job.judge.clone(),
        #[cfg(test)]
        endpoint_override: job.endpoint_override.clone(),
        headers: job.headers.clone(),
        agent_id: job.agent_id.clone(),
        agent: job.agent.clone(),
        stored_model: job.stored_model.clone(),
        tool_policy: job.tool_policy,
        input: Value::Object(
            job.input
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, _)| !matches!(key.as_str(), "messages" | "untilIdle" | "maxIdleMs"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        run_id: job.run_id.clone(),
        is_stream: true,
        resume: None,
        funding_scope: job.funding_scope.clone(),
        stop_when: job.stop_when.clone(),
        on_suspended: job.on_suspended.clone(),
    }
}

fn validate_idle_body(input: &Value, headers: &HeaderMap) -> Result<Duration, Response> {
    let invalid =
        |field: &str, message: &str| super::completion::invalid_request(headers, field, message);
    for field in ["maxIdleMs"] {
        if let Some(value) = input.get(field)
            && !value.as_f64().is_some_and(|value| {
                value.is_finite() && value > 0.0 && value.fract() == 0.0 && value <= u64::MAX as f64
            })
        {
            return Err(invalid(field, "Expected a positive integer"));
        }
    }
    if let Some(value) = input.get("untilIdle") {
        match value {
            Value::Bool(_) => {}
            Value::Object(options) => {
                if let Some(value) = options.get("maxIdleMs")
                    && !value.as_f64().is_some_and(|value| {
                        value.is_finite()
                            && value > 0.0
                            && value.fract() == 0.0
                            && value <= u64::MAX as f64
                    })
                {
                    return Err(invalid(
                        "untilIdle",
                        "Expected a positive integer maxIdleMs",
                    ));
                }
            }
            _ => return Err(invalid("untilIdle", "Expected boolean or options object")),
        }
    }
    Ok(idle_limit(input))
}

fn append_instruction(input: &mut Value, agent: &Value, directive: String) {
    let mut instructions = Vec::new();
    let source = input
        .get("instructions")
        .filter(|value| !value.is_null())
        .or_else(|| agent.get("instructions").filter(|value| !value.is_null()));
    if let Some(source) = source {
        instructions.push(source.clone());
    }
    instructions.push(json!({"role":"system","content":directive}));
    input["instructions"] = Value::Array(instructions);
}

fn reconciled_result(task: &TaskState, invocation: &Value) -> bool {
    if invocation.get("toolCallId").and_then(Value::as_str) != Some(task.tool_call_id.as_str()) {
        return false;
    }
    match task.status.as_str() {
        "completed" => {
            invocation.get("state").and_then(Value::as_str) == Some("result")
                && invocation.get("result") == task.result.as_ref()
        }
        "failed" | "timed_out" => {
            let persisted = task
                .error
                .as_ref()
                .and_then(|error| error.get("message").and_then(Value::as_str));
            invocation.get("state").and_then(Value::as_str) == Some("output-error")
                && invocation.get("errorText").and_then(Value::as_str) == persisted
                && persisted.is_some()
        }
        _ => false,
    }
}

fn continuation_directive(tasks: &[TaskState]) -> String {
    let entries = tasks
        .iter()
        .map(|task| {
            format!(
                "{} ({}), background task {}",
                task.tool_call_id, task.tool_name, task.id
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "IMPORTANT: These tool calls ran as background tasks. Their authoritative results are now in the conversation; do not reinterpret them as foreground calls. The following tool-call IDs have reconciled results: {entries}. Do not call the same tool again."
    )
}
