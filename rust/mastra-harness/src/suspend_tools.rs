//! The two built-in tools that suspend a turn, `ask_user` and `submit_plan`, as the harness
//! registers them. A call to either parks at its authorization, before its handler runs. Once a
//! call is declined or resumed, the handler answers as the original does when it runs outside an
//! agent run: the question or the plan path, as text.

use factory_turn::FactoryError;
use factory_turn::turn_tools::{Tool, ToolHandler};
use serde_json::{Value, json};

/// The wire definitions of every built-in tool, as the provider is offered them.
const BUILTIN_TOOLS: &str = include_str!("../data/builtin-tools.json");

/// The `ask_user` and `submit_plan` tools, in the order the wire lists them.
pub fn suspend_tools() -> Result<Vec<Tool>, FactoryError> {
    let definitions: Vec<Value> = serde_json::from_str(BUILTIN_TOOLS)
        .map_err(|error| FactoryError::new(error.to_string()))?;
    let mut tools = Vec::with_capacity(2);
    for (name, handler) in [
        ("ask_user", AskUser.into_handler()),
        ("submit_plan", SubmitPlan.into_handler()),
    ] {
        let definition = definitions
            .iter()
            .find(|definition| definition.get("name").and_then(Value::as_str) == Some(name))
            .ok_or_else(|| FactoryError::new(format!("{name} is not a built-in tool")))?;
        tools.push(Tool {
            name: name.to_owned(),
            description: text_of(definition, "description")?,
            input_schema: definition
                .get("parameters")
                .cloned()
                .ok_or_else(|| FactoryError::new(format!("{name} has no parameters")))?,
            handler,
        });
    }
    Ok(tools)
}

fn text_of(definition: &Value, key: &str) -> Result<String, FactoryError> {
    definition
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| FactoryError::new(format!("built-in tool has no {key}")))
}

trait IntoHandler {
    fn into_handler(self) -> Box<dyn ToolHandler>;
}

struct AskUser;

struct SubmitPlan;

impl IntoHandler for AskUser {
    fn into_handler(self) -> Box<dyn ToolHandler> {
        Box::new(self)
    }
}

impl IntoHandler for SubmitPlan {
    fn into_handler(self) -> Box<dyn ToolHandler> {
        Box::new(self)
    }
}

impl ToolHandler for AskUser {
    fn call(&self, input: &Value) -> Result<Value, FactoryError> {
        let question = input
            .get("question")
            .and_then(Value::as_str)
            .ok_or_else(|| FactoryError::new("question must be a string"))?;
        let options = input
            .get("options")
            .and_then(Value::as_array)
            .filter(|options| !options.is_empty());
        let selection_mode = input.get("selectionMode").and_then(Value::as_str);
        if selection_mode.is_some() && options.is_none() {
            return Err(FactoryError::new(
                "Failed to ask user: selectionMode requires options.",
            ));
        }
        let mut text = format!("[Question for user]: {question}");
        if let Some(options) = options {
            let labels: Vec<&str> = options
                .iter()
                .filter_map(|option| option.get("label").and_then(Value::as_str))
                .collect();
            text.push_str("\nOptions: ");
            text.push_str(&labels.join(", "));
            text.push_str("\nSelection mode: ");
            text.push_str(selection_mode.unwrap_or("single_select"));
        }
        Ok(json!(text))
    }
}

impl ToolHandler for SubmitPlan {
    fn call(&self, input: &Value) -> Result<Value, FactoryError> {
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| FactoryError::new("path must be a string"))?;
        Ok(json!(format!(
            "[Plan submitted for review]\n\nPath: {path}"
        )))
    }
}
