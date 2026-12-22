use std::sync::Arc;

use serde_json::Value;

use crate::turn::turn_tools::{Tool, ToolFuture, ToolHandler};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskToolName {
    Write,
    Update,
    Complete,
    Check,
}

impl TaskToolName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "task_write",
            Self::Update => "task_update",
            Self::Complete => "task_complete",
            Self::Check => "task_check",
        }
    }
}

impl AsRef<str> for TaskToolName {
    fn as_ref(&self) -> &str {
        (*self).as_str()
    }
}

pub trait TaskListHandle: Send + Sync {
    fn call(&self, tool: TaskToolName, input: Value) -> ToolFuture;
}

pub struct TaskToolDefinition {
    pub name: TaskToolName,
    pub description: String,
    pub input_schema: Value,
}

pub fn task_tools(
    list: &Arc<dyn TaskListHandle>,
    definitions: Vec<TaskToolDefinition>,
) -> Vec<Tool> {
    definitions
        .into_iter()
        .map(|definition| Tool {
            name: definition.name.as_str().to_string(),
            description: definition.description,
            input_schema: definition.input_schema,
            handler: Box::new(Bound {
                name: definition.name,
                list: Arc::clone(list),
            }),
        })
        .collect()
}

struct Bound {
    name: TaskToolName,
    list: Arc<dyn TaskListHandle>,
}

impl ToolHandler for Bound {
    fn call(&self, input: Value) -> ToolFuture {
        self.list.call(self.name, input)
    }
}
