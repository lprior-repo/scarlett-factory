use serde_json::{Value, json};

const BUILTIN_TOOLS: &str = include_str!(concat!(env!("OUT_DIR"), "/builtin-tools.json"));

pub fn controller_tool_schema(name: &str) -> Option<Value> {
    let mut tools: Vec<Value> = match serde_json::from_str(BUILTIN_TOOLS) {
        Ok(tools) => tools,
        Err(_) => return None,
    };
    let mut tool = tools
        .drain(..)
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))?;
    let tool = tool.as_object_mut()?;
    Some(json!({"type":"function","function":{
        "name":tool.remove("name")?,
        "description":tool.remove("description")?,
        "parameters":tool.remove("parameters")?,
    }}))
}

#[cfg(test)]
mod tests {
    use super::controller_tool_schema;

    #[test]
    fn every_builtin_tool_has_an_object_schema() {
        for name in [
            "ask_user",
            "submit_plan",
            "task_write",
            "task_update",
            "task_complete",
            "task_check",
        ] {
            let schema = controller_tool_schema(name).expect("built-in tool exists");
            assert_eq!(schema["function"]["name"], name);
            assert_eq!(schema["function"]["parameters"]["type"], "object");
        }
        assert_eq!(controller_tool_schema("no_such_tool"), None);
    }

    #[test]
    fn submit_plan_requires_a_string_path() {
        let schema = controller_tool_schema("submit_plan").expect("submit_plan exists");
        let parameters = &schema["function"]["parameters"];
        assert_eq!(parameters["required"][0], "path");
        assert_eq!(parameters["properties"]["path"]["type"], "string");
    }
}
