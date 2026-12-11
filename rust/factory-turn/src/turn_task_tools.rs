//! The four code-agent task tools as turn tools. Each call is handed to a
//! [`TaskListHandle`] and awaited where the model's tool call is answered, so a
//! durable store sees every write as it happens.

use std::sync::Arc;

use serde_json::Value;

use crate::FactoryError;

use crate::turn_tools::{Tool, ToolFuture, ToolHandler};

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

/// Answers one task tool call. `input` is the model's `tool_use` input,
/// unchanged; the future's value is the tool result the provider receives. The
/// implementation owns its state: it clones what it needs into the future
/// (for example a pool handle) and awaits the store's per-thread transaction
/// there, so no background task or blocking runtime is involved.
pub trait TaskListHandle: Send + Sync {
    fn call(&self, tool: TaskToolName, input: Value) -> ToolFuture;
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
        tokio::runtime::Handle::current().block_on(self.list.call(self.name, input.clone()))
    }
}
