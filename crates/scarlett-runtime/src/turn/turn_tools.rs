use std::sync::Arc;

use rig_agent::tool::ToolSet as RigToolSet;
use rig_core::message::ToolName;
use rig_core::tool::{DynamicTool, ToolErrorKind, ToolExecutionError, ToolOutput};
use rig_core::wasm_compat::WasmBoxedFuture;
use serde_json::Value;

use crate::turn::FactoryError;

pub type ToolSet = RigToolSet;

pub type ToolFuture = WasmBoxedFuture<'static, Result<Value, FactoryError>>;

pub trait ToolHandler: Send + Sync {
    fn call(&self, input: Value) -> ToolFuture;
}

pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub handler: Box<dyn ToolHandler>,
}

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

pub fn unknown_tool_message(name: &str, available: &[&str]) -> String {
    format!(
        "Tool \"{name}\" not found. Available tools: {}. Call tools by their exact name only — never add prefixes, namespaces, or colons.",
        available.join(", ")
    )
}
