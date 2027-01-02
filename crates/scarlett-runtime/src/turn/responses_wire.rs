use serde_json::Value;

pub fn output_text(response: &Value) -> Option<&str> {
    output_text_item(response).map(|(text, _)| text)
}

/// The message carrying the text may follow reasoning and function-call items.
/// Within an item, a refusal part resolves before plain text (rig-core
/// `text_of` basis); empty strings are skipped.
pub fn output_text_item(response: &Value) -> Option<(&str, Option<&str>)> {
    response.get("output")?.as_array()?.iter().find_map(|item| {
        let text = item.get("content")?.as_array()?.iter().find_map(|part| {
            part.get("refusal")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .or_else(|| {
                    (part.get("type").and_then(Value::as_str) == Some("output_text"))
                        .then(|| part.get("text").and_then(Value::as_str))
                        .flatten()
                        .filter(|text| !text.is_empty())
                })
        })?;
        Some((text, item.get("id").and_then(Value::as_str)))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_refusal_is_the_answer_text() {
        let body = json!({
            "status": "completed",
            "output": [
                {"type": "message", "id": "m1", "role": "assistant",
                 "content": [{"type": "refusal", "refusal": "I can't help with that."}]},
                {"type": "function_call", "name": "t", "call_id": "c1", "arguments": "{}"}
            ]
        });
        assert_eq!(output_text(&body), Some("I can't help with that."));
    }

    #[test]
    fn empty_text_part_does_not_hide_the_answer() {
        let body = json!({"output": [
            {"type": "message", "id": "m1", "content": [{"type": "output_text", "text": ""}]},
            {"type": "message", "id": "m2", "content": [{"type": "output_text", "text": "done"}]}
        ]});
        assert_eq!(output_text_item(&body), Some(("done", Some("m2"))));
    }
}
