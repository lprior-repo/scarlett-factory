//! Plain text completion for side calls such as session titles, over the Rig HTTP path.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::FactoryError;
use crate::provider::WireRequest;
use crate::rig_boundary::{Exchange, Speaker, Turn, anthropic_max_output_tokens, anthropic_unary};
use crate::rig_http::RigHttp;

const ANTHROPIC_DEFAULT_ORIGIN: &str = "https://api.anthropic.com";
const GOOGLE_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";

/// One non-streamed completion from `provider`, with `<think>…</think>` spans removed and the
/// result trimmed. Anthropic and Google are served; any other provider is an error, not a fallback.
pub async fn complete_text(
    provider: &str,
    model_id: &str,
    system: &str,
    user: &str,
) -> Result<String, FactoryError> {
    match provider {
        "anthropic" => anthropic(model_id, system, user).await,
        "google" => google(model_id, system, user).await,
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

/// `@ai-sdk/google` generateContent, non-streamed: the system prompt as `systemInstruction`,
/// the user prompt as one text part, and the original's empty `generationConfig`.
async fn google(model_id: &str, system: &str, user: &str) -> Result<String, FactoryError> {
    let api_key = std::env::var("GOOGLE_GENERATIVE_AI_API_KEY").unwrap_or_default();
    let base_url = std::env::var("GOOGLE_BASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| GOOGLE_DEFAULT_BASE.to_owned());
    let origin = base_url.trim_end_matches('/').to_owned();
    let reply = RigHttp::new(origin)?
        .send_raw(&google_wire(model_id, system, user, &api_key))
        .await?;
    if reply.status / 100 != 2 {
        return Err(FactoryError::new(format!(
            "Model provider returned HTTP {}",
            reply.status
        )));
    }
    let body: Value = serde_json::from_slice(&reply.body)
        .map_err(|error| FactoryError::new(format!("invalid model provider JSON: {error}")))?;
    let text: String = body["candidates"][0]["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["thought"] != true)
        .filter_map(|part| part["text"].as_str())
        .collect();
    Ok(strip_think(&text))
}

/// The generateContent request for `model_id`, as `@ai-sdk/google` builds it: `x-goog-api-key`
/// auth, the system prompt as `systemInstruction`, one user text part, and an empty `generationConfig`.
fn google_wire(model_id: &str, system: &str, user: &str, api_key: &str) -> WireRequest {
    let model_path = if model_id.contains('/') {
        model_id.to_owned()
    } else {
        format!("models/{model_id}")
    };
    WireRequest {
        path: format!("/{model_path}:generateContent"),
        headers: BTreeMap::from([
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-goog-api-key".to_owned(), api_key.to_owned()),
        ]),
        body: serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": user}]}],
            "systemInstruction": {"parts": [{"text": system}]},
            "generationConfig": {},
        }),
    }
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
    use super::{google_wire, strip_think};
    use serde_json::json;

    #[test]
    fn removes_think_spans_and_trims() {
        assert_eq!(strip_think("  <think>a</think>Title  "), "Title");
        assert_eq!(strip_think("<think>x</think>A<think>y\nz</think>B"), "AB");
    }

    #[test]
    fn keeps_unclosed_think() {
        assert_eq!(strip_think("A <think>no close"), "A <think>no close");
    }

    #[test]
    fn google_wire_matches_generate_content_shape() {
        let request = google_wire("gemini-2.5-flash", "sys", "hi", "key");
        assert_eq!(request.path, "/models/gemini-2.5-flash:generateContent");
        assert_eq!(request.headers["x-goog-api-key"], "key");
        assert_eq!(
            request.body,
            json!({
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
                "systemInstruction": {"parts": [{"text": "sys"}]},
                "generationConfig": {},
            })
        );
    }

    #[test]
    fn google_wire_keeps_slashed_model_path() {
        let request = google_wire("tunedModels/x", "", "hi", "k");
        assert_eq!(request.path, "/tunedModels/x:generateContent");
    }
}
