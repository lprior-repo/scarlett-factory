//! The OpenAI Responses follow-up request: the items one completed step appends
//! to the input, and the tool list that goes with it. Shapes follow the shipped
//! original's `@ai-sdk/openai` Responses conversion (`store` defaults to true
//! for input conversion, while the request body omits the key). Assistant text
//! is sent as an `item_reference`, client tool calls inline, and task-state
//! signals as user messages.

use serde_json::{Map, Value, json};

use crate::FactoryError;
use crate::provider::WireRequest;
use crate::tool_call::ExecutedCall;

/// Appends one completed step to the request's `input`: the assistant text of
/// `provider_terminal` as item references, then each executed call with its
/// output, then the task-state signal as a user message.
pub fn append_continuation(
    request: &mut WireRequest,
    provider_terminal: &Value,
    executed: &[ExecutedCall],
    signal: Option<&str>,
) -> Result<(), FactoryError> {
    let input = request
        .body
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| FactoryError::new("responses request has no input array"))?;
    let output = provider_terminal["output"]
        .as_array()
        .ok_or_else(|| FactoryError::new("provider body has no output array"))?;
    for item in output {
        if item["type"].as_str() == Some("message") && has_output_text(item) {
            let id = item["id"]
                .as_str()
                .ok_or_else(|| FactoryError::new("message item has no id"))?;
            input.push(json!({ "type": "item_reference", "id": id }));
        }
    }
    for executed_call in executed {
        let call = executed_call.call();
        input.push(json!({
            "type": "function_call",
            "call_id": call.call_id(),
            "name": call.name().as_str(),
            "arguments": call.args().to_string(),
        }));
        input.push(json!({
            "type": "function_call_output",
            "call_id": call.call_id(),
            "output": output_text(executed_call.result()),
        }));
    }
    if let Some(text) = signal {
        input.push(json!({
            "role": "user",
            "content": [{ "type": "input_text", "text": text }],
        }));
    }
    Ok(())
}

/// Sets the request's tools to `tools`, each built by [`function_tool`], with
/// `tool_choice` auto. An empty list removes both keys, as the original does.
pub fn set_tools(request: &mut WireRequest, tools: Vec<Value>) -> Result<(), FactoryError> {
    let body = request
        .body
        .as_object_mut()
        .ok_or_else(|| FactoryError::new("responses request body is not an object"))?;
    if tools.is_empty() {
        body.remove("tools");
        body.remove("tool_choice");
    } else {
        body.insert("tool_choice".to_owned(), json!("auto"));
        body.insert("tools".to_owned(), Value::Array(tools));
    }
    Ok(())
}

/// One Responses function tool, in the shape the original sends with
/// `strict: false`: the schema goes through as given.
pub fn function_tool(name: &str, description: &str, parameters: &Value) -> Value {
    let mut tool = Map::new();
    tool.insert("type".to_owned(), json!("function"));
    tool.insert("name".to_owned(), json!(name));
    tool.insert("description".to_owned(), json!(description));
    tool.insert("parameters".to_owned(), parameters.clone());
    tool.insert("strict".to_owned(), json!(false));
    Value::Object(tool)
}

fn has_output_text(message: &Value) -> bool {
    message["content"].as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| block["type"].as_str() == Some("output_text"))
    })
}

/// The string a function call output carries: a string as it is, anything
/// else as its compact JSON.
fn output_text(result: &Value) -> String {
    match result {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_call::ToolCall;
    use crate::turn_task_tools::TaskToolName;

    fn request() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({
                "model": "gpt-4o-mini",
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
                "stream": true,
            }),
        }
    }

    fn executed(result: Value) -> ExecutedCall {
        let call = ToolCall::new(
            "call_1".to_owned(),
            TaskToolName::Write,
            "fc_1".to_owned(),
            json!({ "tasks": [] }),
        );
        ExecutedCall::new(call, result)
    }

    #[test]
    fn a_step_appends_text_references_then_calls_then_the_signal() -> Result<(), FactoryError> {
        let mut request = request();
        let terminal = json!({ "output": [
            { "type": "message", "id": "msg_1", "content": [{ "type": "output_text", "text": "ok" }] },
            { "type": "function_call", "call_id": "call_1", "name": "task_write", "arguments": "{}" },
        ] });
        let calls = [executed(json!({ "content": "Tasks updated" }))];

        append_continuation(
            &mut request,
            &terminal,
            &calls,
            Some("<current-task-list/>"),
        )?;

        assert_eq!(
            request.body["input"],
            json!([
                { "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
                { "type": "item_reference", "id": "msg_1" },
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "task_write",
                    "arguments": "{\"tasks\":[]}",
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "{\"content\":\"Tasks updated\"}",
                },
                {
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "<current-task-list/>" }],
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn a_message_without_output_text_adds_no_reference() -> Result<(), FactoryError> {
        let mut request = request();
        let terminal = json!({ "output": [
            { "type": "message", "id": "msg_2", "content": [] },
        ] });

        append_continuation(&mut request, &terminal, &[], None)?;

        assert_eq!(request.body["input"].as_array().map(Vec::len), Some(1));
        Ok(())
    }

    #[test]
    fn a_string_result_is_sent_unquoted() -> Result<(), FactoryError> {
        let mut request = request();
        let terminal = json!({ "output": [] });

        append_continuation(&mut request, &terminal, &[executed(json!("done"))], None)?;

        assert_eq!(request.body["input"][2]["output"], json!("done"));
        Ok(())
    }

    #[test]
    fn tools_set_tool_choice_auto_and_empty_removes_both() -> Result<(), FactoryError> {
        let mut request = request();
        let tool = function_tool("task_check", "Check", &json!({ "type": "object" }));

        set_tools(&mut request, vec![tool.clone()])?;
        assert_eq!(request.body["tool_choice"], json!("auto"));
        assert_eq!(request.body["tools"], json!([tool]));

        set_tools(&mut request, Vec::new())?;
        assert!(request.body.get("tools").is_none());
        assert!(request.body.get("tool_choice").is_none());
        Ok(())
    }
}
