use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use rig_core::catalog::Catalog;
use rig_core::completion::{CachePoint, CacheRetention, OnUnsupported};
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::openai::{OpenAIConfig, responses_api::wire::Responses as ResponsesWire};
use rig_core::providers::registry::ProviderId;
use rig_core::wire::{Body, Mode, Wire};

use serde_json::json;

use super::http_transport::ROUTER_SESSION_HEADER;
use super::request_options::{PROMPT_CACHE_KEY_HASH_PREFIX, PROMPT_CACHE_KEY_MAX_LEN};
use super::*;

fn decode_encoded_json(encoded: rig_core::wire::Encoded) -> Value {
    match encoded.request.into_body() {
        Body::Bytes(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => panic!("encoded wire body was not valid JSON: {error}"),
        },
        Body::Multipart(_) => panic!("unexpected multipart body for completion wire"),
    }
}

fn multi_turn_body(model: &str, with_tools: bool) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": "You are Scarlett."},
            {"role": "user", "content": "Inspect the crate."},
            {
                "role": "assistant",
                "content": "Running tests now.",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "run_cargo_test",
                        "arguments": "{\"package\":\"tiny\"}"
                    }
                }]
            },
            {
                "role": "tool",
                "tool_call_id": "call_1",
                "content": "{\"status\":\"succeeded\"}"
            },
            {"role": "user", "content": "Summarize the result."}
        ],
        "stream": true
    });
    if with_tools {
        body["tools"] = json!([{
            "type": "function",
            "function": {
                "name": "run_cargo_test",
                "description": "run cargo test",
                "parameters": {
                    "type": "object",
                    "properties": {"package": {"type": "string"}}
                }
            }
        }]);
    }
    body
}

const LOOPBACK_DEADLINE: Duration = Duration::from_secs(10);

/// Accepts one connection, failing instead of blocking forever when the
/// client never sends its request.
fn accept_within_deadline(listener: &TcpListener) -> TcpStream {
    if let Err(error) = listener.set_nonblocking(true) {
        panic!("loopback nonblocking setup failed: {error}");
    }
    let deadline = Instant::now() + LOOPBACK_DEADLINE;
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                if let Err(error) = socket
                    .set_nonblocking(false)
                    .and_then(|()| socket.set_read_timeout(Some(LOOPBACK_DEADLINE)))
                {
                    panic!("loopback socket setup failed: {error}");
                }
                return socket;
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("loopback accept failed, no request arrived: {error}"),
        }
    }
}

fn capture_loopback_request() -> (String, std::thread::JoinHandle<String>) {
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => panic!("loopback listener failed: {error}"),
    };
    let address = match listener.local_addr() {
        Ok(address) => address,
        Err(error) => panic!("loopback address unavailable: {error}"),
    };
    let server = std::thread::spawn(move || {
        let mut socket = accept_within_deadline(&listener);
        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        loop {
            let count = match socket.read(&mut buffer) {
                Ok(count) => count,
                Err(error) => panic!("loopback request read failed: {error}"),
            };
            assert_ne!(count, 0);
            request.extend_from_slice(&buffer[..count]);
            let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&request[..head_end]);
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or_default();
            let expected = head_end + 4 + content_length;
            while request.len() < expected {
                let count = match socket.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => panic!("loopback body read failed: {error}"),
                };
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
            }
            let response = "{\"error\":{\"message\":\"captured\"}}";
            let response_head = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            if let Err(error) = socket.write_all(response_head.as_bytes()) {
                panic!("loopback response header write failed: {error}");
            }
            if let Err(error) = socket.write_all(response.as_bytes()) {
                panic!("loopback response body write failed: {error}");
            }
            return String::from_utf8_lossy(&request).into_owned();
        }
    });
    (format!("http://{address}/v1"), server)
}

fn split_http_request(raw: &str) -> (&str, Value) {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        panic!("captured request had no HTTP body separator");
    };
    let json = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => panic!("captured request body was invalid JSON: {error}\n{body}"),
    };
    (head, json)
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (header, value) = line.split_once(':')?;
        header.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

#[test]
fn with_session_id_trims_and_derives_bounded_ascii_prompt_cache_keys() {
    let provider = match RigChatProvider::new("http://127.0.0.1:1/v1", "test-key") {
        Ok(provider) => provider,
        Err(error) => panic!("provider init failed: {error}"),
    };
    assert_eq!(provider.session_id, None);

    let trimmed = provider.with_session_id("  session-42  ");
    assert_eq!(trimmed.session_id.as_deref(), Some("session-42"));

    let cleared = trimmed.with_session_id("   \t\n  ");
    assert_eq!(cleared.session_id, None);

    let short = prompt_cache_key("sess_abc-123");
    assert_eq!(short, "scarlett:sess_abc-123");
    assert!(short.len() <= PROMPT_CACHE_KEY_MAX_LEN);
    assert!(short.bytes().all(|b| b.is_ascii_graphic()));

    let long_id = "x".repeat(80);
    let hashed = prompt_cache_key(&long_id);
    assert_eq!(hashed, prompt_cache_key(&long_id));
    assert!(hashed.starts_with(PROMPT_CACHE_KEY_HASH_PREFIX));
    assert_eq!(hashed.len(), PROMPT_CACHE_KEY_MAX_LEN);
    assert!(hashed.bytes().all(|b| b.is_ascii_graphic()));

    let non_ascii = prompt_cache_key("session-café");
    assert!(non_ascii.starts_with(PROMPT_CACHE_KEY_HASH_PREFIX));
    assert_eq!(non_ascii.len(), PROMPT_CACHE_KEY_MAX_LEN);
    assert!(non_ascii.bytes().all(|b| b.is_ascii_graphic()));

    let with_space = prompt_cache_key("session with spaces");
    assert!(with_space.starts_with(PROMPT_CACHE_KEY_HASH_PREFIX));
    assert_eq!(with_space.len(), PROMPT_CACHE_KEY_MAX_LEN);

    let colliding_prefix = prompt_cache_key("sha256:deadbeef");
    assert!(colliding_prefix.starts_with(PROMPT_CACHE_KEY_HASH_PREFIX));
    assert_eq!(colliding_prefix.len(), PROMPT_CACHE_KEY_MAX_LEN);
}

#[test]
fn chat_completions_wire_carries_the_session_cache_key() {
    let body = json!({
        "model": "gpt-5.4",
        "messages": [{"role": "user", "content": "Hello."}],
        "stream": true
    });
    let (request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    let request = chat_session_request(request, Some("sess_abc-123"));

    let wire = OpenAIConfig::new("test-key").chat(model_name);
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("chat wire encode failed: {error}"),
    };
    assert_eq!(
        decode_encoded_json(encoded)["prompt_cache_key"],
        json!(prompt_cache_key("sess_abc-123"))
    );
}

#[test]
fn anthropic_wire_encodes_one_hour_prefix_and_top_level_ephemeral_without_tools() {
    let body = json!({
        "model": "claude-sonnet-4-6",
        "messages": [
            {"role": "system", "content": "You are Scarlett."},
            {"role": "user", "content": "Hello."}
        ],
        "stream": true
    });
    let (request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    let request = anthropic_session_request(request, model_name, None);
    assert_eq!(request.options.cache, Some(CacheRetention::Short));
    assert_eq!(request.options.on_unsupported, Some(OnUnsupported::Ignore));
    assert_eq!(request.options.cache_key, None);

    let wire = configure_anthropic_wire(AnthropicConfig::new("test-key").completion(model_name));
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("Anthropic wire encode failed: {error}"),
    };
    let json = decode_encoded_json(encoded);

    assert_eq!(json["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(
        json["system"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert!(json.get("prompt_cache_key").is_none());
    assert!(json.get("tools").is_none());
}

#[test]
fn anthropic_wire_encodes_tools_thinking_and_multi_turn_messages_and_preserves_cache_points() {
    let body = multi_turn_body("claude-opus-4-6", true);
    let (mut request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    request.cache_points.push(CachePoint::Messages(1));
    let request = anthropic_session_request(request, model_name, Some("high"));
    assert_eq!(request.cache_points, vec![CachePoint::Messages(1)]);
    assert_eq!(request.options.cache_key, None);

    let wire = configure_anthropic_wire(AnthropicConfig::new("test-key").completion(model_name));
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("Anthropic multi-turn wire encode failed: {error}"),
    };
    let json = decode_encoded_json(encoded);

    assert_eq!(json["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(
        json["tools"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert_eq!(
        json["system"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert_eq!(
        json["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(json.get("thinking").is_some());
    assert!(json.get("prompt_cache_key").is_none());
}

#[test]
fn all_catalog_anthropic_models_pass_prompt_caching_wire_encode() {
    let catalog = Catalog::builtin();
    let anthropic_provider = ProviderId::catalog("anthropic")
        .unwrap_or_else(|| panic!("anthropic provider id missing from rig-core registry"));
    let anthropic_models: Vec<&str> = catalog
        .iter()
        .filter(|spec| spec.provider == anthropic_provider)
        .map(|spec| spec.id.as_str())
        .collect();
    assert!(
        !anthropic_models.is_empty(),
        "expected Anthropic models in rig-core catalog"
    );

    for model_name in anthropic_models {
        for thinking in [None, Some("high")] {
            let body = multi_turn_body(model_name, true);
            let (request, model) = match rig_request(&body) {
                Ok(result) => result,
                Err(error) => panic!("rig_request failed for {model_name}: {error}"),
            };
            let request = anthropic_session_request(request, model, thinking);
            let wire = configure_anthropic_wire(AnthropicConfig::new("test-key").completion(model));
            let encoded = match wire.encode(request, Mode::Streaming) {
                Ok(encoded) => encoded,
                Err(error) => panic!(
                    "Anthropic wire encode failed for {model_name} (thinking={thinking:?}): {error}"
                ),
            };
            let json = decode_encoded_json(encoded);
            assert_eq!(
                json["cache_control"],
                json!({"type": "ephemeral"}),
                "{model_name} thinking={thinking:?}"
            );
            assert_eq!(
                json["tools"][0]["cache_control"],
                json!({"type": "ephemeral", "ttl": "1h"}),
                "{model_name} thinking={thinking:?}"
            );
            assert_eq!(
                json["system"][0]["cache_control"],
                json!({"type": "ephemeral", "ttl": "1h"}),
                "{model_name} thinking={thinking:?}"
            );
        }
    }
}

#[test]
fn openai_responses_gpt_5_6_plus_encodes_cache_key_options_and_breakpoints() {
    let body = multi_turn_body("gpt-5.6-sol", true);
    let (mut request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    request.cache_points.push(CachePoint::Messages(1));
    let request = openai_session_request(request, model_name, Some("high"), Some("sess-56"));
    assert_eq!(request.options.cache, Some(CacheRetention::Long));
    assert_eq!(
        request.options.cache_key.as_deref(),
        Some("scarlett:sess-56")
    );
    assert_eq!(request.options.on_unsupported, Some(OnUnsupported::Ignore));
    assert_eq!(
        request.cache_points,
        vec![
            CachePoint::Messages(1),
            CachePoint::System,
            CachePoint::Messages(4),
        ]
    );

    let wire = ResponsesWire::new(OpenAIConfig::new("test-key"), model_name);
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("OpenAI Responses encode failed: {error}"),
    };
    let json = decode_encoded_json(encoded);

    assert_eq!(json["prompt_cache_key"], "scarlett:sess-56");
    assert_eq!(json["prompt_cache_options"], json!({"ttl": "12h"}));
    assert!(json.get("prompt_cache_retention").is_none());
    let input = json["input"]
        .as_array()
        .unwrap_or_else(|| panic!("Responses input array missing: {json}"));
    // Preserved caller CachePoint::Messages(1) marks the first user message.
    assert_eq!(
        input[0]["content"][0]["prompt_cache_breakpoint"],
        json!({"mode": "explicit"})
    );
    // Auto-populated CachePoint::Messages(4) marks the last non-system message.
    let last = input
        .last()
        .unwrap_or_else(|| panic!("Responses input empty"));
    assert_eq!(
        last["content"][0]["prompt_cache_breakpoint"],
        json!({"mode": "explicit"})
    );
}

#[test]
fn openai_responses_selects_retention_from_catalog_and_degrades_gracefully() {
    // 1. GPT-5.4 supports Long via prompt_cache_retention: "24h" (no breakpoints).
    let body = multi_turn_body("gpt-5.4", false);
    let (request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    let request = openai_session_request(request, model_name, Some("medium"), Some("sess-54"));
    let wire = ResponsesWire::new(OpenAIConfig::new("test-key"), model_name);
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("gpt-5.4 Responses encode failed: {error}"),
    };
    let json = decode_encoded_json(encoded);
    assert_eq!(json["prompt_cache_key"], "scarlett:sess-54");
    assert_eq!(json["prompt_cache_retention"], "24h");
    assert!(json.get("prompt_cache_options").is_none());
    assert!(
        json["input"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|item| item.pointer("/content/0/prompt_cache_breakpoint").is_none())
    );

    // 2. Older model o3 supports Short only -> prompt_cache_retention: "in_memory".
    let body = multi_turn_body("o3", false);
    let (request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    let request = openai_session_request(request, model_name, Some("low"), Some("sess-o3"));
    let wire = ResponsesWire::new(OpenAIConfig::new("test-key"), model_name);
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("o3 Responses encode failed: {error}"),
    };
    let json = decode_encoded_json(encoded);
    assert_eq!(json["prompt_cache_key"], "scarlett:sess-o3");
    assert_eq!(json["prompt_cache_retention"], "in_memory");
    assert!(json.get("prompt_cache_options").is_none());

    // 3. Unlisted model degrades gracefully: no forced retention, keeps prompt_cache_key.
    let body = multi_turn_body("private-deployment", false);
    let (request, model_name) = match rig_request(&body) {
        Ok(result) => result,
        Err(error) => panic!("rig_request failed: {error}"),
    };
    let request = openai_session_request(request, model_name, Some("high"), Some("sess-priv"));
    assert_eq!(request.options.cache, None);
    let wire = ResponsesWire::new(OpenAIConfig::new("test-key"), model_name);
    let encoded = match wire.encode(request, Mode::Streaming) {
        Ok(encoded) => encoded,
        Err(error) => panic!("private-deployment Responses encode failed: {error}"),
    };
    let json = decode_encoded_json(encoded);
    assert_eq!(json["prompt_cache_key"], "scarlett:sess-priv");
    assert!(json.get("prompt_cache_retention").is_none());
    assert!(json.get("prompt_cache_options").is_none());
}

#[test]
fn dedicated_responses_low_with_session_id_sends_prompt_cache_fields_without_router_header() {
    let (base_url, server) = capture_loopback_request();
    let provider = match RigChatProvider::dedicated_responses_low(&base_url, "sol-key") {
        Ok(provider) => provider.with_session_id("dedicated-sess-7"),
        Err(error) => panic!("dedicated provider failed: {error}"),
    };
    let body = json!({
        "model": "gpt-6.2-sol",
        "messages": [
            {"role": "system", "content": "You are Scarlett."},
            {"role": "user", "content": "Say pong."}
        ],
        "stream": true
    });
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(ChatReply::Stream(mut chunks)) = ChatProvider::stream(&provider, &body, &cancel) {
        let _ = chunks.next();
    }
    let raw = match server.join() {
        Ok(request) => request,
        Err(_) => panic!("loopback server panicked"),
    };
    let (head, json) = split_http_request(&raw);
    assert!(head.starts_with("POST /v1/responses "), "{head}");
    assert_eq!(header_value(head, ROUTER_SESSION_HEADER), None);
    assert_eq!(json["reasoning"]["effort"], "low");
    assert_eq!(json["prompt_cache_key"], "scarlett:dedicated-sess-7");
    assert_eq!(json["prompt_cache_options"], json!({"ttl": "12h"}));
    assert_eq!(
        json["input"][0]["content"][0]["prompt_cache_breakpoint"],
        json!({"mode": "explicit"})
    );
}

#[tokio::test]
async fn chat_route_with_session_id_sends_router_header_without_forcing_cache_retention() {
    let body = json!({
        "model": "auto",
        "messages": [
            {"role": "system", "content": "You are Scarlett."},
            {"role": "user", "content": "Say pong."}
        ],
        "stream": true
    });

    // Async path (FundableAsyncChatProvider::stream_with_usage)
    let (base_url, server) = capture_loopback_request();
    let provider = match RigChatProvider::new(&base_url, "router-key") {
        Ok(provider) => provider.with_session_id("  router-sess-async  "),
        Err(error) => panic!("chat provider failed: {error}"),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok((AsyncChatReply::Stream(mut stream), _)) =
        provider.stream_with_usage(&body, &cancel).await
    {
        let _ = futures::StreamExt::next(&mut stream).await;
    }
    let raw = match server.join() {
        Ok(request) => request,
        Err(_) => panic!("async chat loopback server panicked"),
    };
    let (head, json) = split_http_request(&raw);
    assert!(head.starts_with("POST /v1/chat/completions "), "{head}");
    assert_eq!(
        header_value(head, ROUTER_SESSION_HEADER),
        Some("router-sess-async")
    );
    assert!(json.get("prompt_cache_retention").is_none());
    assert!(json.get("prompt_cache_options").is_none());

    // Custom route with session_id must NOT attach x-ai-deals-session or force retention.
    let (base_url, server) = capture_loopback_request();
    let provider = match RigChatProvider::custom(&base_url, HeaderMap::new()) {
        Ok(provider) => provider.with_session_id("custom-sess-ignored"),
        Err(error) => panic!("custom provider failed: {error}"),
    };
    if let Ok((AsyncChatReply::Stream(mut stream), _)) =
        provider.stream_with_usage(&body, &cancel).await
    {
        let _ = futures::StreamExt::next(&mut stream).await;
    }
    let raw = match server.join() {
        Ok(request) => request,
        Err(_) => panic!("custom loopback server panicked"),
    };
    let (head, json) = split_http_request(&raw);
    assert_eq!(header_value(head, ROUTER_SESSION_HEADER), None);
    assert!(json.get("prompt_cache_retention").is_none());
    assert!(json.get("prompt_cache_options").is_none());
}

#[test]
fn sync_chat_route_with_session_id_sends_router_header_without_forcing_cache_retention() {
    let body = json!({
        "model": "auto",
        "messages": [
            {"role": "system", "content": "You are Scarlett."},
            {"role": "user", "content": "Say pong."}
        ],
        "stream": true
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let (base_url, server) = capture_loopback_request();
    let provider = match RigChatProvider::new(&base_url, "router-key") {
        Ok(provider) => provider.with_session_id("router-sess-sync"),
        Err(error) => panic!("chat provider failed: {error}"),
    };
    if let Ok(ChatReply::Stream(mut chunks)) = ChatProvider::stream(&provider, &body, &cancel) {
        let _ = chunks.next();
    }
    let raw = match server.join() {
        Ok(request) => request,
        Err(_) => panic!("sync chat loopback server panicked"),
    };
    let (head, json) = split_http_request(&raw);
    assert!(head.starts_with("POST /v1/chat/completions "), "{head}");
    assert_eq!(
        header_value(head, ROUTER_SESSION_HEADER),
        Some("router-sess-sync")
    );
    assert!(json.get("prompt_cache_retention").is_none());
    assert!(json.get("prompt_cache_options").is_none());
}
