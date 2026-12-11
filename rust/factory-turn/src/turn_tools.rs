//! The tools a turn may call. The registry is rig's insertion-ordered
//! `ToolSet`, whose definitions feed the provider request; the handlers stay
//! this crate's and run behind rig's dynamic tools.

use std::sync::Arc;

use rig_agent::tool::ToolSet as RigToolSet;
use rig_core::message::ToolName;
use rig_core::tool::{DynamicTool, ToolErrorKind, ToolExecutionError, ToolOutput};
use rig_core::wasm_compat::WasmBoxedFuture;
use serde_json::Value;

use crate::FactoryError;

/// The tools of one turn, in registration order.
pub type ToolSet = RigToolSet;

/// The outcome of one tool call, owned by the future that runs it.
pub type ToolFuture = WasmBoxedFuture<'static, Result<Value, FactoryError>>;

/// Runs one tool. The input is the model's `tool_use` input, unchanged. The
/// future owns everything it needs, so a durable handler awaits its store per
/// call and the turn loop never blocks.
pub trait ToolHandler: Send + Sync {
    fn call(&self, input: Value) -> ToolFuture;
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

/// Registers `tools` in the given order. A name may appear once: a second
/// registration would replace the first in rig's registry.
pub fn tool_set(tools: Vec<Tool>) -> Result<ToolSet, FactoryError> {
    let mut set = ToolSet::default();
    for tool in tools {
        if set.contains(&tool.name) {
            return Err(FactoryError::new(format!(
                "tool {} is registered twice",
                tool.name
            )));
        }
        let name = ToolName::new(tool.name)
            .map_err(|_| FactoryError::new("tool name must not be empty"))?;
        let run: Arc<dyn ToolHandler> = Arc::from(tool.handler);
        set.add_dynamic_tool(DynamicTool::new(
            name,
            tool.description,
            tool.input_schema,
            move |input| {
                let run = Arc::clone(&run);
                Box::pin(async move {
                    match run.call(input).await {
                        Ok(value) => Ok(ToolOutput::json(value)),
                        Err(error) => Err(ToolExecutionError::new(ToolErrorKind::Other, error.0)),
                    }
                }) as WasmBoxedFuture<'static, _>
            },
        ));
    }
    Ok(set)
}

/// The text a model sees when it names a tool that is not registered.
pub fn unknown_tool_message(name: &str, available: &[&str]) -> String {
    format!(
        "Tool \"{name}\" not found. Available tools: {}. Call tools by their exact name only — never add prefixes, namespaces, or colons.",
        available.join(", ")
    )
}
