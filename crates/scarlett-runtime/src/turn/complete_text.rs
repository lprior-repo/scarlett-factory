use std::collections::BTreeMap;

use rig_core::wire::Mode;
use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::models_dev;
use crate::turn::provider::WireRequest;
use crate::turn::provider_endpoint::is_safe_provider_base;
use crate::turn::rig_boundary::{
    ChatProvider, Exchange, Speaker, Turn, anthropic_max_output_tokens, anthropic_unary, chat_body,
    responses_body,
};
use crate::turn::rig_http::RigHttp;
use crate::turn::turn_wire::{attach_anthropic_system_cache, static_system_cache_key};

const OPENAI_DEFAULT_BASE: &str = "https://api.openai.com/v1";
const ANTHROPIC_DEFAULT_BASE: &str = "https://api.anthropic.com/v1";
const GOOGLE_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
/// Requests one Google answer may take, counting the first.
const MAX_GOOGLE_ROUNDS: usize = 16;

pub async fn complete_text(
    provider: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<String, FactoryError> {
    let tenant = uuid::Uuid::new_v4().to_string();
    complete_text_scoped(provider, model_id, turns, &tenant, "unscoped-isolated").await
}

pub async fn complete_text_scoped(
    provider: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    if provider == "scarlett" {
        return Err(FactoryError::new("provider scarlett is retired"));
    }

    let text = match provider {
        "openai" => openai(model_id, turns, tenant, policy).await?,
        "anthropic" => anthropic(model_id, turns, tenant, policy).await?,
        "google" => google(model_id, turns, tenant, policy).await?,
        other => models_dev_text(other, model_id, turns, tenant, policy).await?,
    };
    Ok(strip_think(&text))
}

async fn openai(
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    let api_key = api_key("openai")?;
    let base = match models_dev::base_url("openai") {
        Some(base) => base,
        None => OPENAI_DEFAULT_BASE.to_owned(),
    };
    responses_text(&api_key, &base, model_id, turns, tenant, policy, true).await
}

fn responses_request(
    api_key: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    cache_static_system: bool,
) -> Result<WireRequest, FactoryError> {
    let exchange = Exchange {
        model: model_id,
        max_tokens: None,
        turns,
    };
    let mut wire = responses_body(api_key, &exchange, Mode::Unary)?;
    if cache_static_system {
        let prefix = turns
            .iter()
            .take_while(|turn| turn.speaker == Speaker::System)
            .flat_map(|turn| turn.parts.iter().copied());
        if let Some(key) = static_system_cache_key("scarlett-text", prefix) {
            let Some(body) = wire.body.as_object_mut() else {
                return Err(FactoryError::new("responses request body is not an object"));
            };
            body.insert("prompt_cache_key".to_owned(), json!(key));
        }
    }
    Ok(wire)
}

async fn responses_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
    cache_static_system: bool,
) -> Result<String, FactoryError> {
    let wire = responses_request(api_key, model_id, turns, cache_static_system)?;
    let http = scoped_http(origin(validate_provider_base(base)?), &wire, tenant, policy)?;
    let body = send_json(&http, &wire).await?;
    let text: String = body
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").is_some_and(|kind| kind == "message"))
        .flat_map(|item| {
            item.get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter(|block| block.get("type").is_some_and(|kind| kind == "output_text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    Ok(text)
}

async fn anthropic(
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    let api_key = api_key("anthropic")?;
    let base = match models_dev::base_url("anthropic") {
        Some(base) => base,
        None => ANTHROPIC_DEFAULT_BASE.to_owned(),
    };
    anthropic_text(&api_key, &base, model_id, turns, tenant, policy, true).await
}

fn anthropic_request(
    api_key: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    cache_static_system: bool,
) -> Result<WireRequest, FactoryError> {
    let exchange = Exchange {
        model: model_id,
        max_tokens: Some(anthropic_output_cap(model_id)),
        turns,
    };
    let mut wire = anthropic_unary(api_key, &exchange)?;
    if cache_static_system {
        attach_anthropic_system_cache(&mut wire.body);
    }
    Ok(wire)
}

async fn anthropic_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
    cache_static_system: bool,
) -> Result<String, FactoryError> {
    let wire = anthropic_request(api_key, model_id, turns, cache_static_system)?;
    let http = scoped_http(origin(validate_provider_base(base)?), &wire, tenant, policy)?;
    let body = send_json(&http, &wire).await?;
    Ok(anthropic_content(&body))
}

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

async fn google(
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    let api_key = api_key("google")?;
    let base = match models_dev::base_url("google") {
        Some(base) => base,
        None => GOOGLE_DEFAULT_BASE.to_owned(),
    };
    google_text(&api_key, &base, model_id, turns, tenant, policy).await
}

async fn google_text(
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    let base = validate_provider_base(base)?;
    let http = RigHttp::with_pool_scope(
        base.trim_end_matches('/').to_owned(),
        tenant,
        api_key,
        policy,
    )?;
    let mut text = String::new();
    let mut continuation: Option<String> = None;
    for _ in 0..MAX_GOOGLE_ROUNDS {
        let wire = google_wire(model_id, turns, api_key, continuation.as_deref());
        let body = send_json(&http, &wire).await?;
        let candidate = google_candidate(&body)?;
        let parts = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .ok_or_else(|| FactoryError::new("Google candidate has no content parts"))?;
        push_text_parts(&mut text, parts);
        continuation = if candidate
            .get("finishReason")
            .is_some_and(|reason| reason == "CONTINUATION")
        {
            let token = match candidate.get("continuationToken").and_then(Value::as_str) {
                Some(token) if !token.is_empty() => token,
                _ => {
                    return Err(FactoryError::new("Google continuation has no token"));
                }
            };
            Some(token.to_owned())
        } else {
            None
        };
        if continuation.is_none() {
            if text.is_empty() {
                return Err(FactoryError::new("Google candidate has no text"));
            }
            return Ok(text);
        }
    }
    Err(FactoryError::new(format!(
        "Google continuation limit exceeded after {MAX_GOOGLE_ROUNDS} rounds"
    )))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    Responses,
    AnthropicMessages,
    GenerateContent,
    Chat,
    VercelGateway,
}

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

async fn models_dev_text(
    provider: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    if models_dev::provider(provider).is_none() {
        return Err(FactoryError::new(format!(
            "complete_text does not support provider {provider}"
        )));
    }
    let api_key = api_key(provider)?;
    let base = match models_dev::model_base_url(provider, model_id) {
        Some(base) => base,
        None => {
            return Err(FactoryError::new(format!(
                "no base url for provider {provider}"
            )));
        }
    };
    let wire = models_dev_wire(
        provider,
        models_dev::uses_responses(provider, model_id),
        models_dev::npm(provider, model_id),
    );
    match wire {
        Wire::Responses => {
            responses_text(&api_key, &base, model_id, turns, tenant, policy, false).await
        }
        Wire::AnthropicMessages => {
            anthropic_text(&api_key, &base, model_id, turns, tenant, policy, false).await
        }
        Wire::GenerateContent => {
            google_text(&api_key, &base, model_id, turns, tenant, policy).await
        }
        Wire::Chat => chat_text(provider, &api_key, &base, model_id, turns, tenant, policy).await,
        Wire::VercelGateway => Err(FactoryError::new(format!(
            "complete_text does not yet speak the {provider} gateway wire"
        ))),
    }
}

async fn chat_text(
    provider: &str,
    api_key: &str,
    base: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    tenant: &str,
    policy: &str,
) -> Result<String, FactoryError> {
    let wire = chat_request(provider, api_key, model_id, turns)?;
    let base = validate_provider_base(base)?;
    let http = RigHttp::with_pool_scope(
        base.trim_end_matches('/').to_owned(),
        tenant,
        api_key,
        policy,
    )?;
    let body = send_json(&http, &wire).await?;
    chat_content(&body)
}

fn scoped_http(
    base: String,
    wire: &WireRequest,
    tenant: &str,
    policy: &str,
) -> Result<RigHttp, FactoryError> {
    let mut credential_hasher = blake3::Hasher::new();
    for (name, value) in &wire.headers {
        let name_len = u64::try_from(name.len())
            .map_err(|error| FactoryError::new(format!("header name too long: {error}")))?;
        let value_len = u64::try_from(value.len())
            .map_err(|error| FactoryError::new(format!("header value too long: {error}")))?;
        credential_hasher.update(&name_len.to_be_bytes());
        credential_hasher.update(name.as_bytes());
        credential_hasher.update(&value_len.to_be_bytes());
        credential_hasher.update(value.as_bytes());
    }
    let credential = credential_hasher.finalize();
    RigHttp::with_pool_scope(base, tenant, credential.to_hex().as_str(), policy)
}

fn api_key(provider: &str) -> Result<String, FactoryError> {
    match models_dev::api_key(provider) {
        Some(key) => Ok(key),
        None => Err(FactoryError::new(format!(
            "no API key for provider {provider}"
        ))),
    }
}

fn validate_provider_base(base: &str) -> Result<&str, FactoryError> {
    if is_safe_provider_base(base) {
        Ok(base)
    } else {
        Err(FactoryError::new("Invalid or unsafe provider base URL"))
    }
}

fn google_candidate(body: &Value) -> Result<&Value, FactoryError> {
    if body
        .get("promptFeedback")
        .and_then(|feedback| feedback.get("blockReason"))
        .and_then(Value::as_str)
        .is_some_and(|reason| !reason.is_empty() && reason != "BLOCK_REASON_UNSPECIFIED")
    {
        return Err(FactoryError::new("Google blocked the prompt"));
    }
    let candidate = match body
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
    {
        Some(candidate) => candidate,
        None => return Err(FactoryError::new("Google response has no candidate")),
    };
    if candidate
        .get("finishReason")
        .and_then(Value::as_str)
        .is_some_and(|reason| {
            matches!(
                reason,
                "SAFETY"
                    | "RECITATION"
                    | "BLOCKLIST"
                    | "PROHIBITED_CONTENT"
                    | "SPII"
                    | "IMAGE_SAFETY"
            )
        })
    {
        return Err(FactoryError::new("Google blocked the candidate"));
    }
    if candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .is_none()
    {
        return Err(FactoryError::new("Google candidate has no content parts"));
    }
    Ok(candidate)
}

fn origin(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    match trimmed.strip_suffix("/v1") {
        Some(origin) => origin.to_owned(),
        None => trimmed.to_owned(),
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

pub(super) fn chat_message_text(body: &Value) -> Option<&str> {
    body.get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
}

fn chat_content(body: &Value) -> Result<String, FactoryError> {
    match chat_message_text(body) {
        Some(text) => Ok(text.to_owned()),
        None => Err(FactoryError::new(
            "model provider reply has no message content",
        )),
    }
}

fn chat_request(
    provider: &str,
    api_key: &str,
    model_id: &str,
    turns: &[Turn<'_>],
) -> Result<WireRequest, FactoryError> {
    let exchange = Exchange {
        model: model_id,
        max_tokens: None,
        turns,
    };
    // Providers rig-core knows get their own dialect's encoding; everything
    // else falls back to the OpenAI-compatible dialect.
    let chat_provider = match ChatProvider::from_id(provider) {
        Some(provider) => provider,
        None => ChatProvider::Custom,
    };
    let mut wire = chat_body(chat_provider, api_key, &exchange, Mode::Unary)?;
    // Keep the chat-completions path the hand-rolled request used. `chat_body`
    // emits a `/v1/...` path that would double the base URL's trailing `/v1`
    // for providers whose models.dev base already ends in one.
    wire.path = "/chat/completions".to_owned();
    Ok(wire)
}

fn json_headers(extra: &[(&str, &str)]) -> BTreeMap<String, String> {
    std::iter::once(("content-type", "application/json"))
        .chain(extra.iter().copied())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn push_text_parts(out: &mut String, parts: &Value) {
    parts
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part.get("thought").is_none_or(|thought| thought != true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .for_each(|text| out.push_str(text));
}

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
    let mut body = serde_json::Map::new();
    body.insert("generationConfig".to_owned(), json!({}));
    if is_gemma(model_id) {
        if !system.is_empty()
            && let Some(first) = contents.first_mut()
            && first.get("role").is_some_and(|role| role == "user")
        {
            let prefix = json!({"text": format!("{system}\n\n")});
            if let Some(parts) = first.get_mut("parts").and_then(Value::as_array_mut) {
                parts.insert(0, prefix);
            }
        }
    } else if !system.is_empty() {
        body.insert(
            "systemInstruction".to_owned(),
            json!({"parts": [{"text": system}]}),
        );
    }
    body.insert("contents".to_owned(), Value::Array(contents));
    if let Some(token) = continuation {
        body.insert("continuationToken".to_owned(), json!(token));
    }
    WireRequest {
        path: format!("/{model_path}:generateContent"),
        headers: json_headers(&[("x-goog-api-key", api_key)]),
        body: Value::Object(body),
    }
}

fn is_gemma(model_id: &str) -> bool {
    model_id
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("gemma-"))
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
    #[test]
    fn replays_anthropic_model_caps() -> Result<(), serde_json::Error> {
        for line in include_str!("../../tests/turn/fixtures/anthropic_caps.jsonl").lines() {
            let case: serde_json::Value = serde_json::from_str(line)?;
            let model = case["model"].as_str().unwrap_or_default();
            assert_eq!(
                case["maxTokens"],
                super::anthropic_output_cap(model),
                "{model}"
            );
            assert_eq!(
                case["known"],
                super::anthropic_max_output_tokens(model).is_some(),
                "{model}"
            );
        }
        Ok(())
    }

    use super::{chat_request, google_wire, origin, strip_think};
    use crate::turn::rig_boundary::{Speaker, Turn};
    use serde_json::json;

    fn turn<'a>(speaker: Speaker, parts: &'a [&'a str]) -> Turn<'a> {
        Turn { speaker, parts }
    }

    #[tokio::test]
    async fn retired_scarlett_provider_is_rejected_before_request() {
        assert_eq!(
            super::complete_text("scarlett", "model", &[]).await,
            Err(crate::turn::FactoryError::new(
                "provider scarlett is retired"
            ))
        );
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

    /// Answers `rounds` requests with "a", asking to continue on all but the
    /// last when `finishes`. Returns the reply and how many requests arrived.
    async fn google_rounds(
        rounds: usize,
        finishes: bool,
    ) -> (Result<String, crate::turn::FactoryError>, usize) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let seen = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&seen);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback listener");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                // The request ends with its JSON body.
                let mut request = Vec::new();
                while !request.ends_with(b"}") {
                    if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
                        break;
                    }
                }
                let round = counter.fetch_add(1, Ordering::SeqCst) + 1;
                let reason = if finishes && round == rounds {
                    "STOP"
                } else {
                    "CONTINUATION"
                };
                let body = json!({"candidates": [{
                    "content": {"parts": [{"text": "a"}]},
                    "finishReason": reason,
                    "continuationToken": "tok"
                }]})
                .to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        let turns = [turn(Speaker::User, &["hi"])];
        let reply = super::google_text("k", &base, "gemini-2.5-flash", &turns, "t", "p").await;
        server.abort();
        (reply, seen.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn google_continuation_stops_at_the_round_limit() {
        let limit = super::MAX_GOOGLE_ROUNDS;
        let (reply, requests) = google_rounds(limit, false).await;
        let error = reply.expect_err("an endless continuation must fail").0;
        assert!(error.contains("continuation limit exceeded"), "{error}");
        assert_eq!(requests, limit);

        let (reply, requests) = google_rounds(limit, true).await;
        assert_eq!(reply, Ok("a".repeat(limit)));
        assert_eq!(requests, limit);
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
    fn plain_chat_sends_every_turn_as_a_string() -> Result<(), crate::turn::FactoryError> {
        let turns = [
            turn(Speaker::System, &["sys"]),
            turn(Speaker::Assistant, &["a", "b"]),
        ];
        // "perplexity" has no rig-core ChatProvider id, so it falls back to the
        // OpenAI-compatible dialect whose system content flattens to a string.
        let request = chat_request("perplexity", "key", "m", &turns)?;
        assert_eq!(request.path, "/chat/completions");
        assert_eq!(request.body["messages"][0]["content"], "sys");
        assert_eq!(
            request.body["messages"][1],
            json!({"role": "assistant", "content": "ab"})
        );
        Ok(())
    }

    #[test]
    fn anthropic_request_caches_long_static_system_only_when_enabled()
    -> Result<(), crate::turn::FactoryError> {
        use crate::turn::turn_wire::STATIC_SYSTEM_CACHE_MIN_BYTES;

        let short_turns = [
            turn(Speaker::System, &["brief"]),
            turn(Speaker::User, &["hi"]),
        ];
        let short = super::anthropic_request("k", "claude-sonnet-4-6", &short_turns, true)?;
        assert_eq!(short.body["max_tokens"], 128_000);
        assert!(short.body["system"][0].get("cache_control").is_none());

        let long_sys = "instruction ".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES / 12 + 1);
        let long_parts = [long_sys.as_str()];
        let long_turns = [
            turn(Speaker::System, &long_parts),
            turn(Speaker::User, &["hi"]),
        ];
        let cached = super::anthropic_request("k", "claude-fable-5-2", &long_turns, true)?;
        assert_eq!(cached.body["max_tokens"], 128_000);
        assert_eq!(
            cached.body["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert!(
            cached.body["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );

        let third_party = super::anthropic_request("k", "kimi-k2", &long_turns, false)?;
        assert!(third_party.body["system"][0].get("cache_control").is_none());
        Ok(())
    }

    #[test]
    fn responses_request_sets_prompt_cache_key_for_long_leading_system_prefix()
    -> Result<(), crate::turn::FactoryError> {
        use crate::turn::turn_wire::STATIC_SYSTEM_CACHE_MIN_BYTES;

        let long_sys = "policy ".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES / 7 + 1);
        let long_parts = [long_sys.as_str()];
        let turns = [
            turn(Speaker::System, &long_parts),
            turn(Speaker::User, &["hi"]),
        ];
        let cached = super::responses_request("k", "gpt-5", &turns, true)?;
        let key = cached.body["prompt_cache_key"]
            .as_str()
            .expect("long OpenAI system prefix must carry prompt_cache_key");
        assert!(key.starts_with("scarlett-text-"));
        assert!(key.len() <= 64);

        let short_turns = [
            turn(Speaker::System, &["short"]),
            turn(Speaker::User, &["hi"]),
        ];
        let short = super::responses_request("k", "gpt-5", &short_turns, true)?;
        assert!(short.body.get("prompt_cache_key").is_none());

        let third_party = super::responses_request("k", "grok-4", &turns, false)?;
        assert!(third_party.body.get("prompt_cache_key").is_none());
        Ok(())
    }
}
