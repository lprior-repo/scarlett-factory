//! The tools a turn may call: their wire definitions for the provider, and the
//! name lookup the tool loop dispatches through.

use serde_json::{Value, json};

use crate::FactoryError;

/// Runs one tool. The input is the model's `tool_use` input, unchanged.
pub trait ToolHandler {
    fn call(&self, input: &Value) -> Result<Value, FactoryError>;
}

/// A tool as the provider sees it, plus the handler that runs it.
pub struct Tool {
    pub name: String,
    pub description: String,
    /// The JSON Schema of the input. The caller supplies it; the original
    /// derives it from a Zod schema, which this crate does not reproduce.
    pub input_schema: Value,
    pub handler: Box<dyn ToolHandler>,
}

/// The tools of one turn, in registration order.
pub struct ToolSet {
    tools: Vec<Tool>,
}

impl ToolSet {
    pub fn new(tools: Vec<Tool>) -> Self {
        Self { tools }
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    pub fn find(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.tools.iter().map(|tool| tool.name.as_str()).collect()
    }

    pub fn wire_definitions(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                })
            })
            .collect()
    }
}

/// The text a model sees when it names a tool that is not registered.
pub fn unknown_tool_message(name: &str, available: &[&str]) -> String {
    format!(
        "Tool \"{name}\" not found. Available tools: {}. Call tools by their exact name only — never add prefixes, namespaces, or colons.",
        available.join(", ")
    )
}
