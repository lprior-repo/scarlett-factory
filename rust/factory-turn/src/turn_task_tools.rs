//! The four code-agent task tools as turn tools. The thread's task list lives
//! with the caller: each call is applied to it synchronously through
//! [`TaskListHandle`], and the caller loads the list before the turn and
//! persists it after the turn.

use std::sync::Arc;

use serde_json::Value;

use crate::FactoryError;
use crate::turn_tools::{Tool, ToolHandler};

/// The task tools, named as the provider sees them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskToolName {
    Write,
    Update,
    Complete,
    Check,
}

impl TaskToolName {
    /// The tool name registered with the provider.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "task_write",
            Self::Update => "task_update",
            Self::Complete => "task_complete",
            Self::Check => "task_check",
        }
    }
}

/// Applies one task tool call to the thread's in-memory list. `input` is the
/// model's `tool_use` input, unchanged. The returned value is the tool result
/// the provider receives.
pub trait TaskListHandle: Send + Sync {
    fn call(&self, tool: TaskToolName, input: &Value) -> Result<Value, FactoryError>;
}

/// The provider-facing definition of one task tool. The caller supplies the
/// description and JSON Schema the original registers.
pub struct TaskToolDefinition {
    pub name: TaskToolName,
    pub description: String,
    pub input_schema: Value,
}

/// The task tools, in the given order, sharing one list handle.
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
    fn call(&self, input: &Value) -> Result<Value, FactoryError> {
        self.list.call(self.name, input)
    }
}
