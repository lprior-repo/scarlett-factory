use serde_json::Value;

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;
use crate::turn::rig_boundary::anthropic_max_output_tokens;
use crate::turn::rig_http::RigHttp;

pub fn anthropic_content(body: &Value) -> String {
    body.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").is_some_and(|kind| kind == "text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect()
}

pub fn anthropic_output_cap(model_id: &str) -> u64 {
    static OLDER_DATA: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        match regex::Regex::new(r"claude-(?:instant(?:-|$)|v?2(?:$|[-.:])|3(?:$|[-.]))") {
            Ok(regex) => Some(regex),
            Err(_) => None,
        }
    });
    match anthropic_max_output_tokens(model_id) {
        Some(cap) => cap,
        None => {
            if model_id.contains("claude-")
                && !OLDER_DATA
                    .as_ref()
                    .is_some_and(|older_data| older_data.is_match(model_id))
            {
                128_000
            } else {
                4_096
            }
        }
    }
}

pub(crate) async fn send_json(http: &RigHttp, wire: &WireRequest) -> Result<Value, FactoryError> {
    let reply = http.send_raw(wire).await?;
    if reply.status / 100 != 2 {
        return Err(FactoryError::new(format!(
            "Model provider returned HTTP {}",
            reply.status
        )));
    }
    serde_json::from_slice(&reply.body)
        .map_err(|error| FactoryError::new(format!("invalid model provider JSON: {error}")))
}

pub(crate) fn chat_message_text(body: &Value) -> Option<&str> {
    body.get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
}

pub(crate) fn strip_think(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after_open)) = rest.split_once("<think>") {
        let Some((_, after_close)) = after_open.split_once("</think>") else {
            break;
        };
        out.push_str(before);
        rest = after_close;
    }
    out.push_str(rest);
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::{anthropic_output_cap, strip_think};
    use crate::turn::rig_boundary::anthropic_max_output_tokens;

    #[test]
    fn replays_anthropic_model_caps() -> Result<(), serde_json::Error> {
        for line in include_str!("../../tests/turn/fixtures/anthropic_caps.jsonl").lines() {
            let case: serde_json::Value = serde_json::from_str(line)?;
            let model = case["model"].as_str().unwrap_or_default();
            assert_eq!(case["maxTokens"], anthropic_output_cap(model), "{model}");
            assert_eq!(
                case["known"],
                anthropic_max_output_tokens(model).is_some(),
                "{model}"
            );
        }
        Ok(())
    }

    #[test]
    fn removes_think_spans_and_trims() {
        assert_eq!(strip_think("  <think>a</think>Title  "), "Title");
        assert_eq!(strip_think("<think>x</think>A<think>y\nz</think>B"), "AB");
    }

    #[test]
    fn keeps_unclosed_think() {
        assert_eq!(strip_think("A <think>no close"), "A <think>no close");
    }
}
