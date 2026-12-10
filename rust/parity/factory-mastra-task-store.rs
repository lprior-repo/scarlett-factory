#![allow(dead_code)]
//! Memory-backed task tools: `@mastra/core/dist/state-processor-B9kxpM53.js:317-404` (store
//! resolution, `readTaskStore`, `applyTaskMutation`) and `:410-590` (tool bodies, catch blocks).
//! The thread's list is the `threadState` row `(threadId, "task")` in `mastra_thread_state`, read
//! and written exactly as `@mastra/pg` `getState`/`setState` do (`index.js:26966-27010`).
//! A mutation runs in a transaction behind a per-thread advisory lock, the database form of the
//! original's per-thread mutation queue.

use super::factory_mastra_task_list::{
    Answer, Mutation, Status, TASK_STATE_TYPE, Task, TaskInput, apply, check,
};
use super::factory_mastra_task_tools::TaskTool;
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

const READ_TASKS: &str = r#"SELECT "value"::text FROM mastra_thread_state
    WHERE "threadId" = $1 AND "type" = $2 LIMIT 1"#;

const WRITE_TASKS: &str = r#"INSERT INTO mastra_thread_state
    ("threadId", "type", "value", "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
    VALUES ($1, $2, $3::text::jsonb, $4::timestamp, $5::timestamptz, $4::timestamp, $5::timestamptz)
    ON CONFLICT ("threadId", "type")
    DO UPDATE SET "value" = EXCLUDED."value",
                  "updatedAt" = EXCLUDED."updatedAt",
                  "updatedAtZ" = EXCLUDED."updatedAtZ""#;

/// Serializes the mutation for one thread across concurrent requests.
const LOCK_THREAD: &str = "SELECT pg_advisory_xact_lock(hashtextextended('mastra:task:' || $1, 0))";

/// `readTaskStore`: the stored list, or none when the row or its value is absent.
async fn read_tasks(conn: &mut sqlx::PgConnection, thread_id: &str) -> Result<Vec<Task>, String> {
    let row: Option<(Option<String>,)> = sqlx::query_as(READ_TASKS)
        .bind(thread_id)
        .bind(TASK_STATE_TYPE)
        .fetch_optional(conn)
        .await
        .map_err(|error| error.to_string())?;
    let Some((Some(raw),)) = row else {
        return Ok(Vec::new());
    };
    let value: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let Value::Array(items) = value else {
        return Ok(Vec::new());
    };
    items
        .iter()
        .map(|item| {
            Task::from_json(item).ok_or_else(|| "stored task has an invalid shape".to_owned())
        })
        .collect()
}

/// `setState`: the same upsert `@mastra/pg` issues, stamping both timestamps with `now`.
async fn write_tasks(
    conn: &mut sqlx::PgConnection,
    thread_id: &str,
    tasks: &[Task],
) -> Result<(), String> {
    let value = Value::Array(tasks.iter().map(Task::to_json).collect()).to_string();
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    sqlx::query(WRITE_TASKS)
        .bind(thread_id)
        .bind(TASK_STATE_TYPE)
        .bind(value)
        .bind(&now)
        .bind(&now)
        .execute(conn)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// `applyTaskMutation`: reads the list, applies `mutation`, and persists it only when the answer
/// is not an error. The result is the tool's answer.
async fn mutate(pool: &PgPool, thread_id: &str, mutation: Mutation) -> Result<Answer, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    sqlx::query(LOCK_THREAD)
        .bind(thread_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    let current = read_tasks(&mut tx, thread_id).await?;
    let answer = apply(current, mutation);
    if !answer.is_error {
        write_tasks(&mut tx, thread_id, &answer.tasks).await?;
    }
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(answer)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing {key}"))
}

fn optional_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn status(value: &Value) -> Result<Status, String> {
    Status::parse(text(value, "status")?).ok_or_else(|| "invalid status".to_owned())
}

fn write_inputs(data: &Value) -> Result<Vec<TaskInput>, String> {
    let items = data
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing tasks".to_owned())?;
    items
        .iter()
        .map(|item| {
            Ok(TaskInput {
                id: optional_text(item, "id").map(str::to_owned),
                content: text(item, "content")?.to_owned(),
                status: status(item)?,
                active_form: text(item, "activeForm")?.to_owned(),
            })
        })
        .collect()
}

fn mutation_for(tool: TaskTool, data: &Value) -> Result<Mutation, String> {
    match tool {
        TaskTool::Write => Ok(Mutation::Write(write_inputs(data)?)),
        TaskTool::Update => Ok(Mutation::Update {
            id: text(data, "id")?.to_owned(),
            content: optional_text(data, "content").map(str::to_owned),
            status: data.get("status").map(|_| status(data)).transpose()?,
            active_form: optional_text(data, "activeForm").map(str::to_owned),
        }),
        TaskTool::Complete => Ok(Mutation::Complete(text(data, "id")?.to_owned())),
        TaskTool::Check => Err("task_check has no mutation".to_owned()),
    }
}

/// The memory-backed answer to a valid task call, with the original's catch-block messages.
/// `data` has already passed the input schema.
pub(super) async fn answer(pool: &PgPool, thread_id: &str, tool: TaskTool, data: &Value) -> Value {
    if matches!(tool, TaskTool::Check) {
        let mut conn = match pool.acquire().await {
            Ok(conn) => conn,
            Err(error) => return check_failure(&error.to_string()),
        };
        return match read_tasks(&mut conn, thread_id).await {
            Ok(tasks) => check(&tasks),
            Err(message) => check_failure(&message),
        };
    }
    let outcome = match mutation_for(tool, data) {
        Ok(mutation) => mutate(pool, thread_id, mutation).await,
        Err(message) => Err(message),
    };
    match outcome {
        Ok(answer) => answer.to_json(),
        Err(message) => json!({
            "content": format!("{}: {message}", failure_prefix(tool)),
            "tasks": [],
            "isError": true,
        }),
    }
}

fn failure_prefix(tool: TaskTool) -> &'static str {
    match tool {
        TaskTool::Write => "Failed to update tasks",
        TaskTool::Update => "Failed to update task",
        TaskTool::Complete => "Failed to complete task",
        TaskTool::Check => "Failed to check tasks",
    }
}

fn check_failure(message: &str) -> Value {
    let mut value = check(&[]);
    value["content"] = json!(format!("Failed to check tasks: {message}"));
    value["isError"] = json!(true);
    value
}
