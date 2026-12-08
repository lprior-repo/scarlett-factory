//! Plain text completion for side calls such as session titles, over the Rig HTTP path.

use serde_json::Value;

use crate::FactoryError;
use crate::rig_boundary::{Exchange, Speaker, Turn, anthropic_max_output_tokens, anthropic_unary};
use crate::rig_http::RigHttp;

const ANTHROPIC_DEFAULT_ORIGIN: &str = "https://api.anthropic.com";

/// One non-streamed completion from `provider`, with `<think>…</think>` spans removed and the
/// result trimmed. Only Anthropic is served; any other provider is an error, not a fallback.
pub async fn complete_text(
    provider: &str,
    model_id: &str,
    system: &str,
    user: &str,
) -> Result<String, FactoryError> {
    match provider {
        "anthropic" => anthropic(model_id, system, user).await,
        other => Err(FactoryError::new(format!(
            "complete_text does not support provider {other}"
        ))),
    }
}

async fn anthropic(model_id: &str, system: &str, user: &str) -> Result<String, FactoryError> {
    let api_key = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
    let base_url = std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default();
    let origin = if base_url.is_empty() {
        ANTHROPIC_DEFAULT_ORIGIN.to_owned()
    } else {
        base_url
            .trim_end_matches('/')
            .trim_end_matches("/v1")
            .to_owned()
    };
    let max_tokens = anthropic_max_output_tokens(model_id).ok_or_else(|| {
        FactoryError::new(format!("no Anthropic output cap for model {model_id}"))
    })?;
    let system_parts = [system];
    let user_parts = [user];
    let mut turns = Vec::with_capacity(2);
    if !system.is_empty() {
        turns.push(Turn {
            speaker: Speaker::System,
            parts: &system_parts,
        });
    }
    turns.push(Turn {
        speaker: Speaker::User,
        parts: &user_parts,
    });
    let exchange = Exchange {
        model: model_id,
        max_tokens: Some(max_tokens),
        turns: &turns,
    };
    let wire = anthropic_unary(&api_key, &exchange)?;
    let reply = RigHttp::new(origin)?.send_raw(&wire).await?;
    if reply.status / 100 != 2 {
        return Err(FactoryError::new(format!(
            "Model provider returned HTTP {}",
            reply.status
        )));
    }
    let body: Value = serde_json::from_slice(&reply.body)
        .map_err(|error| FactoryError::new(format!("invalid model provider JSON: {error}")))?;
    let text: String = body["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    Ok(strip_think(&text))
}

/// Removes every `<think>` span up to its first `</think>`, as `/<think>[\s\S]*?<\/think>/g`
/// does, then trims. An unclosed `<think>` is left in place.
fn strip_think(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        let after_open = &rest[start + "<think>".len()..];
        let Some(end) = after_open.find("</think>") else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &after_open[end + "</think>".len()..];
    }
    out.push_str(rest);
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::strip_think;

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
