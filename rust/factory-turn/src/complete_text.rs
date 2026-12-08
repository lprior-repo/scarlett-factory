//! Plain text completion for side calls such as session titles, over the Rig HTTP path.

use std::collections::BTreeMap;

use rig_core::wire::Mode;
use serde_json::{Value, json};

use crate::FactoryError;
use crate::models_dev;
use crate::provider::WireRequest;
use crate::rig_boundary::{
    Exchange, Speaker, Turn, anthropic_max_output_tokens, anthropic_unary, responses_body,
};
use crate::rig_http::RigHttp;

const OPENAI_DEFAULT_BASE: &str = "https://api.openai.com/v1";
const ANTHROPIC_DEFAULT_BASE: &str = "https://api.anthropic.com/v1";
const GOOGLE_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
const MASTRA_DEFAULT_GATEWAY: &str = "https://gateway-api.mastra.ai";
const UNLISTED_ANTHROPIC_OUTPUT_CAP: u64 = 4_096;

/// One non-streamed completion from `provider` for `turns`, with `<think>…</think>` spans removed
/// and the result trimmed. Each provider is called over its own wire; a provider with no
/// registry entry is an error, not a fallback.
pub async fn complete_text(
    provider: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    let text = match provider {
        "openai" => openai(model_id, turns).await?,
        "anthropic" => anthropic(model_id, turns).await?,
        "google" => google(model_id, turns).await?,
        "mastra" => mastra(model_id, turns).await?,
        other => models_dev_text(other, model_id, turns).await?,
    };
    Ok(strip_think(&text))
}

async fn openai(model_id: &str, turns: &[Turn<'_>]) -> Result<String, FactoryError> {
    let api_key = api_key("openai")?;
    let base = models_dev::base_url("openai").unwrap_or_else(|| OPENAI_DEFAULT_BASE.to_owned());
    responses_text(&api_key, &base, model_id, turns).await
}

/// One non-streamed OpenAI Responses call against `base`; the output text parts are joined.
async fn responses_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    let exchange = Exchange {
        model: model_id,
        max_tokens: None,
        turns,
    };
    let wire = responses_body(api_key, &exchange, Mode::Unary)?;
    let body = send_json(&RigHttp::new(origin(base))?, &wire).await?;
    let text: String = body["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "message")
        .flat_map(|item| item["content"].as_array().into_iter().flatten())
        .filter(|block| block["type"] == "output_text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    Ok(text)
}

async fn anthropic(model_id: &str, turns: &[Turn<'_>]) -> Result<String, FactoryError> {
    let api_key = api_key("anthropic")?;
    let base =
        models_dev::base_url("anthropic").unwrap_or_else(|| ANTHROPIC_DEFAULT_BASE.to_owned());
    anthropic_text(&api_key, &base, model_id, turns).await
}

/// One non-streamed Anthropic Messages call against `base`, the text blocks joined. Every registry
/// Anthropic base ends in `/v1`, which `origin` strips before the `/v1/messages` path is appended.
async fn anthropic_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    let exchange = Exchange {
        model: model_id,
        max_tokens: Some(anthropic_output_cap(model_id)),
        turns,
    };
    let wire = anthropic_unary(api_key, &exchange)?;
    let body = send_json(&RigHttp::new(origin(base))?, &wire).await?;
    let text: String = body["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    Ok(text)
}

/// The output cap `@ai-sdk/anthropic` sends for `model_id`: its table entry, else the 4096 the SDK
/// uses for a model it does not list.
fn anthropic_output_cap(model_id: &str) -> u64 {
    anthropic_max_output_tokens(model_id).unwrap_or(UNLISTED_ANTHROPIC_OUTPUT_CAP)
}

/// `@ai-sdk/google` generateContent, non-streamed. The system turns go to `systemInstruction`
/// (for Gemma models they are prepended to the first user turn instead, as the SDK does), each
/// other turn is one `contents` entry, and the original's empty `generationConfig` is sent. A
/// `CONTINUATION` candidate is re-requested with its `continuationToken` until a final candidate
/// arrives; text parts are joined in order.
async fn google(model_id: &str, turns: &[Turn<'_>]) -> Result<String, FactoryError> {
    let api_key = api_key("google")?;
    let base = models_dev::base_url("google").unwrap_or_else(|| GOOGLE_DEFAULT_BASE.to_owned());
    google_text(&api_key, &base, model_id, turns).await
}

/// One non-streamed generateContent call against `base`; the wire is described on [`google`].
async fn google_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    let http = RigHttp::new(base.trim_end_matches('/').to_owned())?;
    let mut text = String::new();
    let mut continuation: Option<String> = None;
    loop {
        let wire = google_wire(model_id, turns, api_key, continuation.as_deref());
        let body = send_json(&http, &wire).await?;
        let candidate = &body["candidates"][0];
        push_text_parts(&mut text, &candidate["content"]["parts"]);
        continuation = if candidate["finishReason"] == "CONTINUATION" {
            candidate["continuationToken"].as_str().map(str::to_owned)
        } else {
            None
        };
        if continuation.is_none() {
            return Ok(text);
        }
    }
}

/// The Mastra model gateway's OpenAI-compatible chat completions.
async fn mastra(model_id: &str, turns: &[Turn<'_>]) -> Result<String, FactoryError> {
    let api_key = std::env::var("MASTRA_GATEWAY_API_KEY")
        .ok()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| FactoryError::new("MASTRA_GATEWAY_API_KEY is not set"))?;
    let gateway = std::env::var("MASTRA_GATEWAY_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| MASTRA_DEFAULT_GATEWAY.to_owned());
    let http = RigHttp::new(format!("{}/v1", origin(&gateway)))?;
    let wire = chat_request(&api_key, model_id, turns, ChatShape::Mastra);
    let body = send_json(&http, &wire).await?;
    chat_content(&body)
}

/// The wire a model is served over, as Mastra's `resolveLanguageModel` picks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    Responses,
    AnthropicMessages,
    GenerateContent,
    Chat,
    /// Vercel's AI gateway, whose own protocol is not ported.
    VercelGateway,
}

/// The wire for a models.dev provider: a `responses` model override first, then the provider id,
/// then the `@ai-sdk` package the model is served through.
fn models_dev_wire(provider: &str, responses_shape: bool, npm: Option<&str>) -> Wire {
    if responses_shape {
        return Wire::Responses;
    }
    match provider {
        "openai" | "xai" => Wire::Responses,
        "anthropic" | "moonshotai" | "moonshotai-cn" => Wire::AnthropicMessages,
        "gemini" | "google" => Wire::GenerateContent,
        "vercel" => Wire::VercelGateway,
        "mistral" | "groq" | "openrouter" | "deepseek" | "perplexity" | "cerebras"
        | "togetherai" | "deepinfra" => Wire::Chat,
        _ if provider.contains("alibaba") => Wire::Chat,
        _ => match npm {
            Some("@ai-sdk/anthropic") => Wire::AnthropicMessages,
            Some("@ai-sdk/google") => Wire::GenerateContent,
            _ => Wire::Chat,
        },
    }
}

/// A provider served from the models.dev registry, over the wire [`models_dev_wire`] picks.
async fn models_dev_text(
    provider: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    if models_dev::provider(provider).is_none() {
        return Err(FactoryError::new(format!(
            "complete_text does not support provider {provider}"
        )));
    }
    let api_key = api_key(provider)?;
    let base = models_dev::model_base_url(provider, model_id)
        .ok_or_else(|| FactoryError::new(format!("no base url for provider {provider}")))?;
    let wire = models_dev_wire(
        provider,
        models_dev::uses_responses(provider, model_id),
        models_dev::npm(provider, model_id),
    );
    match wire {
        Wire::Responses => responses_text(&api_key, &base, model_id, turns).await,
        Wire::AnthropicMessages => anthropic_text(&api_key, &base, model_id, turns).await,
        Wire::GenerateContent => google_text(&api_key, &base, model_id, turns).await,
        Wire::Chat => chat_text(&api_key, &base, model_id, turns).await,
        Wire::VercelGateway => Err(FactoryError::new(format!(
            "complete_text does not yet speak the {provider} gateway wire"
        ))),
    }
}

/// One non-streamed OpenAI-compatible chat completion against `base`.
async fn chat_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    let http = RigHttp::new(base.trim_end_matches('/').to_owned())?;
    let wire = chat_request(api_key, model_id, turns, ChatShape::Plain);
    let body = send_json(&http, &wire).await?;
    chat_content(&body)
}

fn api_key(provider: &str) -> Result<String, FactoryError> {
    models_dev::api_key(provider)
        .ok_or_else(|| FactoryError::new(format!("no API key for provider {provider}")))
}

/// The origin of a base url, without a trailing `/` or `/v1`: Rig's request paths already carry
/// the `/v1` segment.
fn origin(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_owned()
}

/// Sends `wire`, requires a 2xx status, and parses the JSON reply.
async fn send_json(http: &RigHttp, wire: &WireRequest) -> Result<Value, FactoryError> {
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

/// The first choice's message text of a chat completions reply.
fn chat_content(body: &Value) -> Result<String, FactoryError> {
    body["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| FactoryError::new("model provider reply has no message content"))
}

/// How a chat completions request writes its system turns.
#[derive(Clone, Copy)]
enum ChatShape {
    /// Mastra gateway: system text is a content-part list, other turns are plain strings.
    Mastra,
    /// Every turn is a plain string.
    Plain,
}

fn chat_request(
    api_key: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    shape: ChatShape,
) -> WireRequest {
    let messages: Vec<Value> = turns
        .iter()
        .map(|turn| {
            let role = speaker_role(turn.speaker);
            let text = turn.parts.concat();
            match (turn.speaker, shape) {
                (Speaker::System, ChatShape::Mastra) => {
                    json!({"role": role, "content": [{"type": "text", "text": text}]})
                }
                _ => json!({"role": role, "content": text}),
            }
        })
        .collect();
    WireRequest {
        path: "/chat/completions".to_owned(),
        headers: json_headers(&[("authorization", &format!("Bearer {api_key}"))]),
        body: json!({"model": model_id, "messages": messages}),
    }
}

fn speaker_role(speaker: Speaker) -> &'static str {
    match speaker {
        Speaker::System => "system",
        Speaker::User => "user",
        Speaker::Assistant => "assistant",
    }
}

fn json_headers(extra: &[(&str, &str)]) -> BTreeMap<String, String> {
    std::iter::once(("content-type", "application/json"))
        .chain(extra.iter().copied())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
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

/// The generateContent request for `model_id` over `turns`, as `@ai-sdk/google` builds it:
/// `x-goog-api-key` auth, system text as `systemInstruction` (prepended to the first user turn for
/// `gemma-` models), one `contents` entry per non-system turn, an empty `generationConfig`, and
/// the `continuationToken` when resuming a response.
fn google_wire(
    model_id: &str,
    turns: &[Turn<'_>],
    api_key: &str,
    continuation: Option<&str>,
) -> WireRequest {
    let model_path = if model_id.contains('/') {
        model_id.to_owned()
    } else {
        format!("models/{model_id}")
    };
    let system = turns
        .iter()
        .filter(|turn| turn.speaker == Speaker::System)
        .map(|turn| turn.parts.concat())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut contents: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.speaker != Speaker::System)
        .map(|turn| {
            let role = match turn.speaker {
                Speaker::Assistant => "model",
                _ => "user",
            };
            json!({"role": role, "parts": [{"text": turn.parts.concat()}]})
        })
        .collect();
    let mut body = json!({"generationConfig": {}});
    if is_gemma(model_id) {
        if !system.is_empty()
            && let Some(first) = contents.first_mut()
            && first["role"] == "user"
        {
            let prefix = json!({"text": format!("{system}\n\n")});
            if let Some(parts) = first["parts"].as_array_mut() {
                parts.insert(0, prefix);
            }
        }
    } else if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    body["contents"] = Value::Array(contents);
    if let Some(token) = continuation {
        body["continuationToken"] = json!(token);
    }
    WireRequest {
        path: format!("/{model_path}:generateContent"),
        headers: json_headers(&[("x-goog-api-key", api_key)]),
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
    use super::{ChatShape, chat_request, google_wire, origin, strip_think};
    use crate::rig_boundary::{Speaker, Turn};
    use serde_json::json;

    fn turn<'a>(speaker: Speaker, parts: &'a [&'a str]) -> Turn<'a> {
        Turn { speaker, parts }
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

    #[test]
    fn origin_drops_trailing_slash_and_v1() {
        assert_eq!(
            origin("https://api.openai.com/v1/"),
            "https://api.openai.com"
        );
        assert_eq!(
            origin("https://api.anthropic.com"),
            "https://api.anthropic.com"
        );
    }

    #[test]
    fn google_wire_matches_generate_content_shape() {
        let turns = [
            turn(Speaker::System, &["sys"]),
            turn(Speaker::User, &["hi"]),
        ];
        let request = google_wire("gemini-2.5-flash", &turns, "key", None);
        assert_eq!(request.path, "/models/gemini-2.5-flash:generateContent");
        assert_eq!(request.headers["x-goog-api-key"], "key");
        assert_eq!(
            request.body,
            json!({
                "generationConfig": {},
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
                "systemInstruction": {"parts": [{"text": "sys"}]},
            })
        );
    }

    #[test]
    fn google_wire_maps_assistant_turns_to_model_role() {
        let turns = [
            turn(Speaker::User, &["a"]),
            turn(Speaker::Assistant, &["b"]),
            turn(Speaker::User, &["c"]),
        ];
        let request = google_wire("gemini-2.5-flash", &turns, "k", None);
        assert_eq!(request.body["contents"][1]["role"], "model");
        assert_eq!(request.body["contents"][2]["role"], "user");
    }

    #[test]
    fn google_wire_keeps_slashed_model_path() {
        let request = google_wire("tunedModels/x", &[turn(Speaker::User, &["hi"])], "k", None);
        assert_eq!(request.path, "/tunedModels/x:generateContent");
    }

    #[test]
    fn google_wire_prepends_system_text_for_gemma() {
        let turns = [
            turn(Speaker::System, &["sys"]),
            turn(Speaker::User, &["hi"]),
        ];
        let request = google_wire("Gemma-3-27b-it", &turns, "k", None);
        assert!(request.body.get("systemInstruction").is_none());
        assert_eq!(request.body["contents"][0]["parts"][0]["text"], "sys\n\n");
        assert_eq!(request.body["contents"][0]["parts"][1]["text"], "hi");
    }

    #[test]
    fn google_wire_resends_continuation_token() {
        let turns = [
            turn(Speaker::System, &["sys"]),
            turn(Speaker::User, &["hi"]),
        ];
        let request = google_wire("gemini-2.5-flash", &turns, "k", Some("tok"));
        assert_eq!(request.body["continuationToken"], "tok");
        assert_eq!(request.body["systemInstruction"]["parts"][0]["text"], "sys");
    }

    #[test]
    fn mastra_chat_wraps_system_text_in_content_parts() {
        let turns = [
            turn(Speaker::System, &["sys"]),
            turn(Speaker::User, &["hi"]),
        ];
        let request = chat_request("key", "m", &turns, ChatShape::Mastra);
        assert_eq!(request.path, "/chat/completions");
        assert_eq!(request.headers["authorization"], "Bearer key");
        assert_eq!(
            request.body,
            json!({
                "model": "m",
                "messages": [
                    {"role": "system", "content": [{"type": "text", "text": "sys"}]},
                    {"role": "user", "content": "hi"},
                ],
            })
        );
    }

    #[test]
    fn plain_chat_sends_every_turn_as_a_string() {
        let turns = [
            turn(Speaker::System, &["sys"]),
            turn(Speaker::Assistant, &["a", "b"]),
        ];
        let request = chat_request("key", "m", &turns, ChatShape::Plain);
        assert_eq!(request.body["messages"][0]["content"], "sys");
        assert_eq!(
            request.body["messages"][1],
            json!({"role": "assistant", "content": "ab"})
        );
    }
}
