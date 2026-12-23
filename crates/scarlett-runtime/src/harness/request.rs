use serde_json::{Value, json};

pub const MODEL: &str = "gpt-4o-mini";
pub const PROVIDER: &str = "openai";
pub const SYSTEM_PROMPT: &str = "Be helpful";
const BUILTIN_TOOLS: &str = include_str!(concat!(env!("OUT_DIR"), "/builtin-tools.json"));

pub fn controller_tool_schema(name: &str) -> Option<Value> {
    let mut tools: Vec<Value> = serde_json::from_str(BUILTIN_TOOLS).ok()?;
    let mut tool = tools.drain(..).find(|tool| tool["name"] == name)?;
    let tool = tool.as_object_mut()?;
    Some(json!({"type":"function","function":{
        "name":tool.remove("name")?,
        "description":tool.remove("description")?,
        "parameters":tool.remove("parameters")?,
    }}))
}

pub fn turn_body(user_text: &str) -> Result<Value, serde_json::Error> {
    let tools: Value = serde_json::from_str(BUILTIN_TOOLS)?;
    Ok(json!({
        "input": [
            { "content": SYSTEM_PROMPT, "role": "system" },
            { "content": [{ "text": user_text, "type": "input_text" }], "role": "user" }
        ],
        "model": MODEL,
        "stream": true,
        "tool_choice": "auto",
        "tools": tools,
    }))
}

#[cfg(test)]
mod tests {
    use super::turn_body;

    #[test]
    fn turn_body_includes_builtin_tools() {
        let body = turn_body("test").expect("embedded built-in tools are valid JSON");
        let tools = body["tools"]
            .as_array()
            .expect("built-in tools are an array");
        let names = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "ask_user",
                "submit_plan",
                "task_write",
                "task_update",
                "task_complete",
                "task_check"
            ]
        );
        assert!(
            tools
                .iter()
                .all(|tool| tool["parameters"]["type"] == "object")
        );
        let submit_plan = tools
            .iter()
            .find(|tool| tool["name"] == "submit_plan")
            .expect("submit_plan tool exists");
        assert_eq!(submit_plan["parameters"]["required"][0], "path");
        assert_eq!(
            submit_plan["parameters"]["properties"]["path"]["type"],
            "string"
        );
    }
}
