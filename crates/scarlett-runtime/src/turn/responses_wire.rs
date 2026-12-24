use serde_json::Value;

use crate::turn::FactoryError;
use crate::turn::turn_messages::Part;
use crate::turn::turn_wire::{ModelStep, StopReason};

pub fn output_text(response: &Value) -> Option<&str> {
    output_text_item(response).map(|(text, _)| text)
}

/// The message carrying the text may follow reasoning and function-call items.
/// Within an item, a refusal part resolves before plain text (rig-core
/// `text_of` basis); empty strings are skipped.
pub fn output_text_item(response: &Value) -> Option<(&str, Option<&str>)> {
    response["output"].as_array()?.iter().find_map(|item| {
        let text = item["content"].as_array()?.iter().find_map(|part| {
            part["refusal"]
                .as_str()
                .filter(|text| !text.is_empty())
                .or_else(|| {
                    (part["type"] == "output_text")
                        .then(|| part["text"].as_str())
                        .flatten()
                        .filter(|text| !text.is_empty())
                })
        })?;
        Some((text, item["id"].as_str()))
    })
}

/// Fail-closed signals a terminal Responses body must pass before it can
/// read as a step, mirroring `responses_terminal`'s completed contract:
/// a non-null `error` object is a provider failure, and a `failed` status
/// is a documented failure, never a silent success.
fn reject_failed_body(body: &Value) -> Result<(), FactoryError> {
    if let Some(error) = body.get("error").filter(|error| !error.is_null()) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("provider reported an error");
        return Err(FactoryError::new(format!(
            "provider response error: {message}"
        )));
    }
    if body["status"] == "failed" {
        return Err(FactoryError::new(
            "provider response status is failed".to_owned(),
        ));
    }
    Ok(())
}

pub fn parse_responses_step(body: &Value) -> Result<ModelStep, FactoryError> {
    reject_failed_body(body)?;
    let items = body["output"]
        .as_array()
        .ok_or_else(|| FactoryError::new("provider body has no output array"))?;
    // A non-null `incomplete_details` is authoritative even under a
    // `completed` status (contradiction resolves as incomplete).
    let details = body
        .get("incomplete_details")
        .filter(|details| !details.is_null());
    let incomplete = (body["status"] == "incomplete" || details.is_some()).then(|| {
        match details
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str)
        {
            Some("max_output_tokens") => StopReason::Length,
            Some("content_filter") => StopReason::ContentFilter,
            _ => StopReason::Other,
        }
    });
    // Refusal outranks tool calls: a refused turn ends with its text and
    // offers no calls (responses_terminal priority: refusal > calls).
    let refused = items.iter().any(|item| {
        item["type"].as_str() == Some("message")
            && item["content"].as_array().is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block
                        .get("refusal")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.is_empty())
                })
            })
    });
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
                    } else if let Some(text) = block
                        .get("refusal")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        parts.push(Part::Text(text.to_owned()));
                    }
                }
            }
            Some("function_call") if incomplete.is_none() && !refused => {
                let arguments = item["arguments"]
                    .as_str()
                    .ok_or_else(|| FactoryError::new("function_call has no arguments"))?;
                let input = serde_json::from_str(arguments).map_err(|error| {
                    FactoryError::new(format!("function_call arguments are not JSON: {error}"))
                })?;
                let id = item["call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| FactoryError::new("function_call has no call_id"))?;
                let name = item["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| FactoryError::new("function_call has no name"))?;
                parts.push(Part::ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    input,
                });
            }
            _ => {}
        }
    }
    let stop = incomplete.unwrap_or_else(|| {
        if parts
            .iter()
            .any(|part| matches!(part, Part::ToolCall { .. }))
        {
            StopReason::ToolUse
        } else {
            StopReason::EndTurn
        }
    });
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
    fn incomplete_steps_keep_text_and_do_not_offer_tool_calls() -> Result<(), FactoryError> {
        for (reason, expected) in [
            ("max_output_tokens", StopReason::Length),
            ("content_filter", StopReason::ContentFilter),
            ("unknown", StopReason::Other),
        ] {
            let body = json!({
                "status": "incomplete",
                "incomplete_details": {"reason": reason},
                "output": [
                    {"type":"message","content":[{"type":"output_text","text":"partial"}]},
                    {"type":"function_call","name":"not_started","call_id":"c","arguments":"{"}
                ]
            });
            let step = parse_responses_step(&body)?;
            assert_eq!(step.stop, expected);
            assert_eq!(step.parts, [Part::Text("partial".into())]);
        }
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

    #[test]
    fn function_call_requires_call_id_and_name() {
        for call in [
            json!({"type":"function_call","name":"t","arguments":"{}"}),
            json!({"type":"function_call","call_id":"c","arguments":"{}"}),
            json!({"type":"function_call","name":"","call_id":"c","arguments":"{}"}),
            json!({"type":"function_call","name":"t","call_id":"","arguments":"{}"}),
        ] {
            assert!(parse_responses_step(&json!({"output":[call]})).is_err());
        }
    }

    #[test]
    fn failed_status_is_a_provider_error() {
        let body = json!({
            "status": "failed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "half"}]}]
        });
        let error = parse_responses_step(&body).expect_err("failed status must not succeed");
        assert!(error.to_string().contains("failed"));
    }

    #[test]
    fn error_object_under_completed_status_is_a_provider_error() {
        let body = json!({
            "status": "completed",
            "error": {"code": "server_error", "message": "upstream exploded"},
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "x"}]}]
        });
        let error = parse_responses_step(&body).expect_err("non-null error must not succeed");
        assert!(error.to_string().contains("upstream exploded"));
    }

    #[test]
    fn refusal_ends_turn_without_tool_calls() -> Result<(), FactoryError> {
        let body = json!({
            "status": "completed",
            "output": [
                {"type": "message", "id": "m1", "role": "assistant",
                 "content": [{"type": "refusal", "refusal": "I can't help with that."}]},
                {"type": "function_call", "name": "t", "call_id": "c1", "arguments": "{}"}
            ]
        });
        let step = parse_responses_step(&body)?;
        assert_eq!(step.stop, StopReason::EndTurn);
        assert_eq!(
            step.parts,
            vec![Part::Text("I can't help with that.".into())]
        );
        assert_eq!(output_text(&body), Some("I can't help with that."));
        Ok(())
    }

    #[test]
    fn empty_text_part_does_not_hide_the_answer() {
        let body = json!({"output": [
            {"type": "message", "id": "m1", "content": [{"type": "output_text", "text": ""}]},
            {"type": "message", "id": "m2", "content": [{"type": "output_text", "text": "done"}]}
        ]});
        assert_eq!(output_text_item(&body), Some(("done", Some("m2"))));
    }

    #[test]
    fn completed_with_incomplete_details_resolves_incomplete() -> Result<(), FactoryError> {
        let body = json!({
            "status": "completed",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "cut off"}]}]
        });
        let step = parse_responses_step(&body)?;
        assert_eq!(step.stop, StopReason::Length);
        assert_eq!(step.parts, vec![Part::Text("cut off".into())]);
        Ok(())
    }
}
