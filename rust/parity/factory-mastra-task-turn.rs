//! The task tools inside a model turn: the provider definitions and the answer to each call. The
//! answer runs the original's input validation and, for a memory-backed thread, the durable store,
//! awaited in the turn's own future.

use super::factory_js_text::json_value;
use super::factory_mastra_task_store::answer;
use super::factory_mastra_task_tools::TaskTool;
use factory_turn::FactoryError;
use factory_turn::turn_task_tools::{TaskListHandle, TaskToolDefinition, TaskToolName};
use factory_turn::turn_tools::ToolFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::Arc;

/// The task list of one memory-backed thread.
pub(super) struct ThreadTaskList {
    pool: PgPool,
    thread_id: String,
}

impl ThreadTaskList {
    pub(super) fn new(pool: PgPool, thread_id: String) -> Arc<dyn TaskListHandle> {
        Arc::new(Self { pool, thread_id })
    }
}

fn parse(tool: TaskToolName) -> TaskTool {
    match tool {
        TaskToolName::Write => TaskTool::Write,
        TaskToolName::Update => TaskTool::Update,
        TaskToolName::Complete => TaskTool::Complete,
        TaskToolName::Check => TaskTool::Check,
    }
}

/// The four task tools in the original's registration order, with the descriptions and schemas it
/// sends to the provider.
pub(super) fn definitions() -> Vec<TaskToolDefinition> {
    vec![
        TaskToolDefinition {
            name: TaskToolName::Write,
            description: TASK_WRITE_DESCRIPTION.to_owned(),
            input_schema: task_write_schema(),
        },
        TaskToolDefinition {
            name: TaskToolName::Update,
            description: TASK_UPDATE_DESCRIPTION.to_owned(),
            input_schema: task_update_schema(),
        },
        TaskToolDefinition {
            name: TaskToolName::Complete,
            description: TASK_COMPLETE_DESCRIPTION.to_owned(),
            input_schema: task_complete_schema(),
        },
        TaskToolDefinition {
            name: TaskToolName::Check,
            description: TASK_CHECK_DESCRIPTION.to_owned(),
            input_schema: task_check_schema(),
        },
    ]
}

/// Answers one task tool call: the original's validation error for invalid input (the parsed 200
/// body), otherwise the store's answer for `thread_id`.
pub(super) async fn execute(
    pool: &PgPool,
    thread_id: &str,
    tool: TaskToolName,
    input: &Value,
) -> Result<Value, FactoryError> {
    let tool = parse(tool);
    let bytes = serde_json::to_vec(input).map_err(|error| FactoryError::new(error.to_string()))?;
    let js = json_value(&bytes).map_err(|_| FactoryError::new("tool input is not JSON"))?;
    if let Some(body) = tool.invalid_input(&js) {
        return serde_json::from_str(&body).map_err(|error| FactoryError::new(error.to_string()));
    }
    Ok(answer(pool, thread_id, tool, input).await)
}

impl TaskListHandle for ThreadTaskList {
    fn call(&self, tool: TaskToolName, input: Value) -> ToolFuture {
        let pool = self.pool.clone();
        let thread_id = self.thread_id.clone();
        Box::pin(async move { execute(&pool, &thread_id, tool, &input).await })
    }
}

const TASK_ID_DESCRIPTION: &str = "Stable task identifier (for example, 'task_investigate_tests'). Keep this unchanged across updates.\nconstraints: minimum length 1";

fn task_write_schema() -> Value {
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "additionalProperties": false,
        "properties": {
            "tasks": {
                "description": "The complete updated task list",
                "items": {
                    "additionalProperties": false,
                    "properties": {
                        "activeForm": {
                            "description": "Present continuous form shown during execution (e.g., 'Fixing authentication bug')\nconstraints: minimum length 1",
                            "type": "string"
                        },
                        "content": {
                            "description": "Task description in imperative form (e.g., 'Fix authentication bug')\nconstraints: minimum length 1",
                            "type": "string"
                        },
                        "id": {
                            "anyOf": [
                                { "description": TASK_ID_DESCRIPTION, "type": "string" },
                                { "type": "null" }
                            ],
                            "description": TASK_ID_DESCRIPTION
                        },
                        "status": {
                            "description": "Current task status",
                            "enum": ["pending", "in_progress", "completed"],
                            "type": "string"
                        }
                    },
                    "required": ["content", "status", "activeForm", "id"],
                    "type": "object",
                    "x-optional": ["id"]
                },
                "type": "array"
            }
        },
        "required": ["tasks"],
        "type": "object"
    })
}

fn task_update_schema() -> Value {
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "additionalProperties": false,
        "properties": {
            "id": { "description": TASK_ID_DESCRIPTION, "type": "string" },
            "content": {
                "description": "New task description in imperative form\nconstraints: minimum length 1",
                "type": "string"
            },
            "status": {
                "description": "New task status",
                "enum": ["pending", "in_progress", "completed"],
                "type": "string"
            },
            "activeForm": {
                "description": "New present continuous form shown during execution\nconstraints: minimum length 1",
                "type": "string"
            }
        },
        "required": ["id"],
        "type": "object"
    })
}

fn task_complete_schema() -> Value {
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "additionalProperties": false,
        "properties": {
            "id": { "description": TASK_ID_DESCRIPTION, "type": "string" }
        },
        "required": ["id"],
        "type": "object"
    })
}

fn task_check_schema() -> Value {
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "additionalProperties": false,
        "properties": {},
        "type": "object"
    })
}

const TASK_WRITE_DESCRIPTION: &str = r#"Create and manage a structured task list for your current coding session. This helps you track progress, organize complex tasks, and demonstrate thoroughness to the user.

Usage:
- Use this to create the initial task list or replace the whole list after replanning
- Pass the FULL task list each time this tool is called (replaces the previous list)
- Each task has: id (stable identifier), content (imperative), status (pending, in_progress, or completed), activeForm (present continuous)
- IDs must be unique. If duplicate explicit IDs are provided, the duplicate task is returned with a generated fallback ID
- Keep task IDs stable across updates. If omitted, IDs are generated and returned in the tool result
- When an ID is omitted while rewriting an existing list, one unambiguous matching task may reuse an existing ID
- Prefer single-task update tools when they are available
- Mark tasks in_progress BEFORE starting work (only ONE at a time)
- Mark tasks completed IMMEDIATELY after finishing
- Use this for multi-step tasks requiring 3+ distinct actions

States:
- pending: Not yet started
- in_progress: Currently working on (limit to ONE)
- completed: Finished successfully"#;

const TASK_UPDATE_DESCRIPTION: &str = r#"Update one task in the current task list by stable ID. Use this for targeted changes to one existing task.

Usage:
- Provide the task ID returned by the task-list tools
- Include only the fields that changed
- Use status to move a task between pending, in_progress, and completed
- Use task_complete when only marking a task completed
- If the ID is unknown, the tool returns an error with available task IDs"#;

const TASK_COMPLETE_DESCRIPTION: &str = r#"Mark one task completed by stable ID. Use this when one tracked task is finished.

Usage:
- Provide the task ID returned by the task-list tools
- If the ID is unknown, the tool returns an error with available task IDs"#;

const TASK_CHECK_DESCRIPTION: &str = r#"Check the completion status of your current task list. Use this before finishing tracked work to ensure all tasks are completed.

Returns:
- Human-readable content summary with task counts and incomplete task IDs
- Structured task list snapshot with stable IDs
- summary object with total, completed, inProgress, pending, incomplete, hasTasks, and allCompleted
- incompleteTasks array for tasks that still need work

summary.allCompleted is true only when at least one tracked task exists and every tracked task is completed. If no tasks exist, summary.hasTasks is false and summary.allCompleted is false."#;
