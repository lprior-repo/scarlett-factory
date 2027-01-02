use super::scarlett_task_list::{
    Answer, Mutation, Status, TASK_STATE_TYPE, Task, TaskInput, apply, check,
};
use super::scarlett_task_tools::TaskTool;
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use crate::units::agent_subscribe::lease::{ThreadLease, renew_in};
use scarlett_runtime::pg::memory_api::MemoryScope;

const READ_TASKS: &str = r#"SELECT "value"::text FROM scarlett_thread_state
    WHERE "threadId" = $1 AND "type" = $2 AND org_id = $3 AND project_id = $4 LIMIT 1"#;

const WRITE_TASKS: &str = r#"INSERT INTO scarlett_thread_state
    ("threadId", "type", "value", "createdAt", "createdAtZ", "updatedAt", "updatedAtZ", org_id, project_id)
    VALUES ($1, $2, $3::text::jsonb, $4::timestamp, $5::timestamptz, $4::timestamp, $5::timestamptz, $6, $7)
    ON CONFLICT ("threadId", "type")
    DO UPDATE SET "value" = EXCLUDED."value",
                  "updatedAt" = EXCLUDED."updatedAt",
                  "updatedAtZ" = EXCLUDED."updatedAtZ"
    WHERE scarlett_thread_state.org_id = EXCLUDED.org_id
      AND scarlett_thread_state.project_id = EXCLUDED.project_id"#;

const LOCK_THREAD: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('scarlett:task:' || $1, 0))";

async fn read_tasks(conn: &mut sqlx::PgConnection, scope: &MemoryScope, thread_id: &str) -> Result<Vec<Task>, String> {
    let row: Option<(Option<String>,)> = sqlx::query_as(READ_TASKS)
        .bind(thread_id)
        .bind(TASK_STATE_TYPE)
        .bind(scope.org_id())
        .bind(scope.project_id())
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

async fn write_tasks(
    conn: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    thread_id: &str,
    tasks: &[Task],
) -> Result<(), String> {
    let value = Value::Array(tasks.iter().map(Task::to_json).collect()).to_string();
    let now = Utc::now();
    sqlx::query(WRITE_TASKS)
        .bind(thread_id)
        .bind(TASK_STATE_TYPE)
        .bind(value)
        .bind(now.naive_utc())
        .bind(now)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(conn)
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| if result.rows_affected() == 1 { Ok(()) } else { Err("Task state belongs to another project".to_owned()) })
}

async fn mutate(pool: &PgPool, scope: &MemoryScope, thread_id: &str, mutation: Mutation, lease: Option<&ThreadLease>) -> Result<Answer, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    sqlx::query(LOCK_THREAD)
        .bind(thread_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    let current = read_tasks(&mut tx, scope, thread_id).await?;
    let answer = apply(current, mutation);
    if !answer.is_error {
        if let Some(lease) = lease {
            renew_in(&mut tx, lease).await.map_err(|error| error.to_string())?;
        }
        write_tasks(&mut tx, scope, thread_id, &answer.tasks).await?;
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

pub(super) async fn answer(pool: &PgPool, scope: &MemoryScope, thread_id: &str, tool: TaskTool, data: &Value) -> Value {
    answer_for_run(pool, scope, thread_id, tool, data, None).await
}

pub(super) async fn answer_for_run(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    tool: TaskTool,
    data: &Value,
    lease: Option<&ThreadLease>,
) -> Value {
    if matches!(tool, TaskTool::Check) {
        let mut conn = match pool.acquire().await {
            Ok(conn) => conn,
            Err(error) => return check_failure(&error.to_string()),
        };
        return match read_tasks(&mut conn, scope, thread_id).await {
            Ok(tasks) => check(&tasks),
            Err(message) => check_failure(&message),
        };
    }
    let outcome = match mutation_for(tool, data) {
        Ok(mutation) => mutate(pool, scope, thread_id, mutation, lease).await,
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
