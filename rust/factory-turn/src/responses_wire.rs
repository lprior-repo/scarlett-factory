//! Reads a completed OpenAI Responses object as one model step: its `message`
//! items become text, its `function_call` items become tool calls.

use serde_json::Value;

use crate::FactoryError;
use crate::turn_messages::Part;
use crate::turn_wire::{ModelStep, StopReason};

/// First `output_text` part of a completed response, in output order.
pub fn output_text(response: &Value) -> Option<&str> {
    response["output"].as_array()?.iter().find_map(|item| {
        item["content"].as_array()?.iter().find_map(|part| {
            (part["type"] == "output_text")
                .then(|| part["text"].as_str())
                .flatten()
        })
    })
}

/// Reads the output items of a completed response, in order.
pub fn parse_responses_step(body: &Value) -> Result<ModelStep, FactoryError> {
    let items = body["output"]
        .as_array()
        .ok_or_else(|| FactoryError::new("provider body has no output array"))?;
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        match item["type"].as_str() {
            Some("message") => {
                let blocks = item["content"]
                    .as_array()
                    .ok_or_else(|| FactoryError::new("message item has no content array"))?;
                for block in blocks {
                    if block["type"].as_str() == Some("output_text") {
                        let text = block["text"]
                            .as_str()
                            .ok_or_else(|| FactoryError::new("output_text block has no text"))?;
                        parts.push(Part::Text(text.to_owned()));
                    }
                }
            }
            Some("function_call") => {
                let arguments = item["arguments"]
                    .as_str()
                    .ok_or_else(|| FactoryError::new("function_call has no arguments"))?;
                let input = serde_json::from_str(arguments).map_err(|error| {
                    FactoryError::new(format!("function_call arguments are not JSON: {error}"))
                })?;
                parts.push(Part::ToolCall {
                    id: item["call_id"].as_str().unwrap_or_default().to_owned(),
                    name: item["name"].as_str().unwrap_or_default().to_owned(),
                    input,
                });
            }
            _ => {}
        }
    }
    let stop = if parts
        .iter()
        .any(|part| matches!(part, Part::ToolCall { .. }))
    {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    };
    Ok(ModelStep { parts, stop })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn function_call_step_parks_on_tool_use() -> Result<(), FactoryError> {
        let body = json!({
            "status": "completed",
            "output": [{
                "type": "function_call",
                "name": "ask_user",
                "call_id": "call_1",
                "arguments": "{\"question\":\"Which one?\"}"
            }]
        });
        let step = parse_responses_step(&body)?;
        assert_eq!(
            step.parts,
            vec![Part::ToolCall {
                id: "call_1".into(),
                name: "ask_user".into(),
                input: json!({"question": "Which one?"}),
            }]
        );
        assert_eq!(step.stop, StopReason::ToolUse);
        Ok(())
    }

    #[test]
    fn message_step_ends_turn_with_its_text() -> Result<(), FactoryError> {
        let body = json!({
            "status": "completed",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Done."}]
            }]
        });
        let step = parse_responses_step(&body)?;
        assert_eq!(step.parts, vec![Part::Text("Done.".into())]);
        assert_eq!(step.stop, StopReason::EndTurn);
        Ok(())
    }

    #[test]
    fn non_json_arguments_are_an_error() -> Result<(), FactoryError> {
        let body = json!({
            "output": [{"type": "function_call", "name": "t", "call_id": "c", "arguments": "{"}]
        });
        assert!(parse_responses_step(&body).is_err());
        Ok(())
    }
}
