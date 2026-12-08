//! Plain text completion for side calls such as session titles, over the Rig HTTP path.

use std::collections::BTreeMap;

use serde_json::{Value, json};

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

/// `@ai-sdk/google` generateContent, non-streamed: the system prompt as `systemInstruction`
/// (omitted for Gemma models, as the SDK does), the user prompt as one text part, and the
/// original's empty `generationConfig`. A `CONTINUATION` candidate is re-requested with its
/// `continuationToken` until a final candidate arrives; text parts are joined in order.
async fn google(model_id: &str, system: &str, user: &str) -> Result<String, FactoryError> {
    let api_key = std::env::var("GOOGLE_GENERATIVE_AI_API_KEY").unwrap_or_default();
    let base_url = std::env::var("GOOGLE_BASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| GOOGLE_DEFAULT_BASE.to_owned());
    let http = RigHttp::new(base_url.trim_end_matches('/').to_owned())?;
    let mut text = String::new();
    let mut continuation: Option<String> = None;
    loop {
        let wire = google_wire(model_id, system, user, &api_key, continuation.as_deref());
        let reply = http.send_raw(&wire).await?;
        if reply.status / 100 != 2 {
            return Err(FactoryError::new(format!(
                "Model provider returned HTTP {}",
                reply.status
            )));
        }
        let body: Value = serde_json::from_slice(&reply.body)
            .map_err(|error| FactoryError::new(format!("invalid model provider JSON: {error}")))?;
        let candidate = &body["candidates"][0];
        push_text_parts(&mut text, &candidate["content"]["parts"]);
        continuation = if candidate["finishReason"] == "CONTINUATION" {
            candidate["continuationToken"].as_str().map(str::to_owned)
        } else {
            None
        };
        if continuation.is_none() {
            return Ok(strip_think(&text));
        }
    }
}

/// Appends the non-thought text parts of one candidate, in order.
fn push_text_parts(out: &mut String, parts: &Value) {
    parts
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["thought"] != true)
        .filter_map(|part| part["text"].as_str())
        .for_each(|text| out.push_str(text));
}

/// The generateContent request for `model_id`, as `@ai-sdk/google` builds it: `x-goog-api-key`
/// auth, the system prompt as `systemInstruction` (omitted for `gemma-` models), one user text
/// part, an empty `generationConfig`, and the `continuationToken` when resuming a response.
fn google_wire(
    model_id: &str,
    system: &str,
    user: &str,
    api_key: &str,
    continuation: Option<&str>,
) -> WireRequest {
    let model_path = if model_id.contains('/') {
        model_id.to_owned()
    } else {
        format!("models/{model_id}")
    };
    let mut body = json!({
        "contents": [{"role": "user", "parts": [{"text": user}]}],
        "generationConfig": {},
    });
    if !is_gemma(model_id) {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    if let Some(token) = continuation {
        body["continuationToken"] = json!(token);
    }
    WireRequest {
        path: format!("/{model_path}:generateContent"),
        headers: BTreeMap::from([
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-goog-api-key".to_owned(), api_key.to_owned()),
        ]),
        body,
    }
}

/// `modelId.toLowerCase().startsWith("gemma-")` in `@ai-sdk/google`.
fn is_gemma(model_id: &str) -> bool {
    model_id
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("gemma-"))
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
        let request = google_wire("gemini-2.5-flash", "sys", "hi", "key", None);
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
        let request = google_wire("tunedModels/x", "", "hi", "k", None);
        assert_eq!(request.path, "/tunedModels/x:generateContent");
    }

    #[test]
    fn google_wire_omits_system_instruction_for_gemma() {
        let request = google_wire("Gemma-3-27b-it", "sys", "hi", "k", None);
        assert!(request.body.get("systemInstruction").is_none());
        assert_eq!(request.body["contents"][0]["parts"][0]["text"], "hi");
    }

    #[test]
    fn google_wire_resends_continuation_token() {
        let request = google_wire("gemini-2.5-flash", "sys", "hi", "k", Some("tok"));
        assert_eq!(request.body["continuationToken"], "tok");
        assert_eq!(request.body["systemInstruction"]["parts"][0]["text"], "sys");
    }
}
