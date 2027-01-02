use std::path::PathBuf;

use rig_core::completion::{Effort, Reasoning};
use rig_core::message::{AssistantContent, CallId, Message, ToolCall, ToolFunction, ToolName};
use rig_core::prelude::ProviderError;
use rig_core::streaming::StreamEvent;
use serde_json::json;

use super::chat_request::rig_messages;
use super::chat_stream::{chunk, sanitize_value, stream_delta, usage_chunk};
use super::sandbox_smoke::env_or;
use super::*;

#[test]
fn only_the_status_a_provider_answered_with_is_kept() {
    use rig_core::ProviderResponseError;

    let busy = http::StatusCode::SERVICE_UNAVAILABLE;
    let quoted = ProviderResponseError::without_status("status 503 Service Unavailable");
    for (error, status) in [
        (
            ProviderError::ProviderResponse(ProviderResponseError::new(busy, "busy")),
            Some(503),
        ),
        (ProviderError::ProviderResponse(quoted), None),
    ] {
        assert_eq!(provider_error(&None, &error).answered_status(), status);
    }
}

#[test]
fn openai_thinking_uses_rig_capabilities_before_the_unknown_model_fallback() {
    for (model, supported) in [
        ("gpt-6.2-sol", true),
        ("o3", false),
        ("gpt-5.3-chat-latest", false),
        ("gpt-5-private-deployment", true),
        ("private-deployment", false),
    ] {
        let request =
            openai_session_request(CompletionRequest::new("hello"), model, Some("high"), None);
        assert_eq!(
            request.options.reasoning,
            supported.then_some(Reasoning::Effort(Effort::High)),
            "{model}"
        );
    }
}

#[test]
fn usage_chunk_reports_tokens_and_only_a_complete_cost() {
    let mut usage = rig_core::completion::Usage::new();
    assert_eq!(usage_chunk(&usage), None);
    usage.input_tokens = Some(30);
    usage.output_tokens = Some(12);
    let Some(report) = usage_chunk(&usage) else {
        panic!("reported usage made no chunk");
    };
    assert_eq!(report["choices"][0]["delta"], json!({}));
    assert_eq!(
        report["usage"],
        json!({"total_tokens": 42, "cost_usd": null})
    );
    usage.total_tokens = Some(50);
    let Some(report) = usage_chunk(&usage) else {
        panic!("reported usage made no chunk");
    };
    assert_eq!(report["usage"]["total_tokens"], 50);
}

struct TestStreamRedactor;

impl StreamingTextRedactor for TestStreamRedactor {
    fn push(&mut self, text: &str, _flush: bool) -> Result<String, String> {
        Ok(text
            .replace("direct-header", "[redacted]")
            .replace("scoped-header", "[redacted]"))
    }
}

fn read_provider_request(socket: &mut std::net::TcpStream) -> String {
    use std::io::Read;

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
        return String::from_utf8_lossy(&request).into_owned();
    }
}

fn capture_provider_request() -> (String, std::thread::JoinHandle<String>) {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => panic!("loopback listener failed: {error}"),
    };
    let address = match listener.local_addr() {
        Ok(address) => address,
        Err(error) => panic!("loopback address unavailable: {error}"),
    };
    let server = std::thread::spawn(move || {
        let (mut socket, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) => panic!("loopback accept failed: {error}"),
        };
        let request = read_provider_request(&mut socket);
        let response = "{\"error\":{\"message\":\"test response\"}}";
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
        request
    });
    (format!("http://{address}/v1"), server)
}

fn send_rejected_stream(provider: &RigChatProvider) {
    let body = json!({
        "model": "gpt-6.2-sol",
        "messages": [{"role": "user", "content": "Say pong."}],
        "stream": true
    });
    let result = ChatProvider::stream(
        provider,
        &body,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    match result {
        Ok(ChatReply::Stream(chunks)) => {
            assert!(chunks.collect::<Result<Vec<_>, _>>().is_err());
        }
        Ok(ChatReply::Status { status, .. }) => assert_eq!(status, 400),
        Err(_) => {}
    }
}

fn assert_provider_request(
    request: &str,
    path: &str,
    key: &str,
    other_key: &str,
    effort: Option<&str>,
) {
    let Some((head, body)) = request.split_once("\r\n\r\n") else {
        panic!("captured request had no HTTP body separator");
    };
    assert!(head.starts_with(&format!("POST {path} ")), "{head}");
    let lower_head = head.to_ascii_lowercase();
    assert!(
        lower_head.contains(&format!("authorization: bearer {key}")),
        "{head}"
    );
    assert!(!lower_head.contains(other_key), "{head}");
    let body: Value = match serde_json::from_str(body) {
        Ok(body) => body,
        Err(error) => panic!("request body was invalid JSON: {error}"),
    };
    assert_eq!(body["model"], "gpt-6.2-sol");
    match effort {
        Some(effort) => assert_eq!(body["reasoning"]["effort"], effort),
        None => assert!(body.get("reasoning").is_none()),
    }
}

#[test]
fn dedicated_responses_low_keeps_endpoint_effort_and_credentials_scoped() {
    let (dedicated_base, dedicated_server) = capture_provider_request();
    let dedicated = match RigChatProvider::dedicated_responses_low(&dedicated_base, "sol-key") {
        Ok(provider) => provider,
        Err(error) => panic!("dedicated Responses provider failed: {error}"),
    };
    send_rejected_stream(&dedicated);
    let dedicated_request = match dedicated_server.join() {
        Ok(request) => request,
        Err(_) => panic!("dedicated loopback server panicked"),
    };
    assert_provider_request(
        &dedicated_request,
        "/v1/responses",
        "sol-key",
        "ordinary-key",
        Some("low"),
    );

    let (ordinary_base, ordinary_server) = capture_provider_request();
    let ordinary = match RigChatProvider::new(&ordinary_base, "ordinary-key") {
        Ok(provider) => provider,
        Err(error) => panic!("ordinary provider failed: {error}"),
    };
    send_rejected_stream(&ordinary);
    let ordinary_request = match ordinary_server.join() {
        Ok(request) => request,
        Err(_) => panic!("ordinary loopback server panicked"),
    };
    assert_provider_request(
        &ordinary_request,
        "/v1/chat/completions",
        "ordinary-key",
        "sol-key",
        None,
    );
}

#[test]
fn rig_custom_transport_preserves_prebuilt_auth_and_headers() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => panic!("loopback listener failed: {error}"),
    };
    let address = match listener.local_addr() {
        Ok(address) => address,
        Err(error) => panic!("loopback address unavailable: {error}"),
    };
    let server = thread::spawn(move || {
        let (mut socket, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) => panic!("loopback accept failed: {error}"),
        };
        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        let body_end = loop {
            let count = match socket.read(&mut buffer) {
                Ok(count) => count,
                Err(error) => panic!("loopback request read failed: {error}"),
            };
            assert_ne!(count, 0);
            request.extend_from_slice(&buffer[..count]);
            if let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n")
            {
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
                break head_end + 4;
            }
        };
        let body = String::from_utf8_lossy(&request[body_end..]);
        assert!(body.contains("selected-custom-model"), "{body}");
        let response = concat!(
            "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected-custom-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong direct-header scoped-header\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected-custom-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let headers = String::from_utf8_lossy(&request[..body_end]);
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer direct-header"),
            "{headers}"
        );
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("x-turn-trace: scoped-header"),
            "{headers}"
        );
        let response_head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.len()
        );
        if let Err(error) = socket.write_all(response_head.as_bytes()) {
            panic!("loopback response header write failed: {error}");
        }
        if let Err(error) = socket.write_all(response.as_bytes()) {
            panic!("loopback response body write failed: {error}");
        }
        String::from_utf8_lossy(&request).into_owned()
    });

    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        reqwest::header::HeaderValue::from_static("Bearer direct-header"),
    );
    headers.insert(
        "x-turn-trace",
        reqwest::header::HeaderValue::from_static("scoped-header"),
    );
    let provider = match RigChatProvider::custom_with_error_redactor(
        &format!("http://{address}/v1"),
        headers,
        Arc::new(|message| {
            message
                .replace("direct-header", "[redacted]")
                .replace("scoped-header", "[redacted]")
        }),
        Arc::new(|| Box::new(TestStreamRedactor)),
    ) {
        Ok(provider) => provider,
        Err(error) => panic!("custom provider configuration failed: {error}"),
    };
    let body = serde_json::json!({
        "model": "selected-custom-model",
        "messages": [{"role": "user", "content": "Say pong."}],
        "stream": true
    });
    let chunks = match ChatProvider::stream(
        &provider,
        &body,
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ) {
        Ok(ChatReply::Stream(chunks)) => chunks.collect::<Result<Vec<_>, _>>(),
        Ok(ChatReply::Status { status, .. }) => panic!("unexpected status reply: {status}"),
        Err(error) => panic!("custom provider stream failed: {error}"),
    };
    let chunks = match chunks {
        Ok(chunks) => chunks,
        Err(error) => panic!("custom provider stream chunk failed: {error}"),
    };
    assert!(chunks.iter().any(|chunk| {
        chunk["choices"][0]["delta"]["content"] == "pong [redacted] [redacted]"
    }));
    match server.join() {
        Ok(_) => {}
        Err(_) => panic!("loopback provider server panicked"),
    }
}

#[test]
fn rig_custom_transport_redacts_status_errors_before_returning_them() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    for status in [401, 500] {
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) => panic!("loopback listener failed: {error}"),
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => panic!("loopback address unavailable: {error}"),
        };
        let server = thread::spawn(move || {
            let (mut socket, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(error) => panic!("loopback accept failed: {error}"),
            };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let count = match socket.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => panic!("loopback request read failed: {error}"),
                };
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
            }
            let body = r#"{"error":{"message":"direct-header scoped-header"}}"#;
            let reason = if status == 401 {
                "Unauthorized"
            } else {
                "Internal Server Error"
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            if let Err(error) = socket.write_all(response.as_bytes()) {
                panic!("loopback response write failed: {error}");
            }
        });
        let provider = match RigChatProvider::custom_with_error_redactor(
            &format!("http://{address}/v1"),
            HeaderMap::new(),
            Arc::new(|message| {
                message
                    .replace("direct-header", "[redacted]")
                    .replace("scoped-header", "[redacted]")
            }),
            Arc::new(|| Box::new(TestStreamRedactor)),
        ) {
            Ok(provider) => provider,
            Err(error) => panic!("custom provider configuration failed: {error}"),
        };
        let request = json!({
            "model": "selected-custom-model",
            "messages": [{"role": "user", "content": "Say pong."}],
            "stream": true
        });
        let result = ChatProvider::stream(
            &provider,
            &request,
            &Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let error = match result {
            Err(error) => error.to_string(),
            Ok(ChatReply::Stream(chunks)) => match chunks.collect::<Result<Vec<_>, _>>() {
                Err(error) => error.to_string(),
                Ok(_) => panic!("upstream status unexpectedly streamed a reply"),
            },
            Ok(ChatReply::Status { status, .. }) => {
                panic!("unexpected status reply: {status}")
            }
        };
        assert!(!error.contains("direct-header"), "{error}");
        assert!(!error.contains("scoped-header"), "{error}");
        assert!(error.contains("[redacted]"), "{error}");
        match server.join() {
            Ok(()) => {}
            Err(_) => panic!("loopback provider server panicked"),
        }
    }
}

#[test]
fn rig_messages_reject_tool_calls_with_missing_identity_or_invalid_arguments() {
    for message in [
        json!({
            "role":"assistant",
            "tool_calls":[{"function":{"name":"tool","arguments":"{}"}}]
        }),
        json!({
            "role":"assistant",
            "tool_calls":[{"id":"","function":{"name":"tool","arguments":"{}"}}]
        }),
        json!({
            "role":"assistant",
            "tool_calls":[{"id":"call_1","function":{"arguments":"{}"}}]
        }),
        json!({
            "role":"assistant",
            "tool_calls":[{"id":"call_1","function":{"name":"","arguments":"{}"}}]
        }),
        json!({
            "role":"assistant",
            "tool_calls":[{"id":"call_1","function":{"name":"tool"}}]
        }),
        json!({
            "role":"assistant",
            "tool_calls":[{"id":"call_1","function":{"name":"tool","arguments":"{"}}]
        }),
    ] {
        assert!(rig_messages(&[message]).is_err());
    }
}

#[test]
fn custom_tool_identity_and_arguments_are_preserved_without_secret_overlap() {
    let redact = Arc::new(|value: &str| value.replace("xy", "[redacted]"));
    let redactor: Option<ErrorRedactor> = Some(redact);
    let mut delta = json!({
        "tool_calls": [{
            "index": 0,
            "id": "call_123",
            "type": "function",
            "function": {"name":"apply_patch", "arguments":"{\"path\":\"src/lib.rs\"}"}
        }]
    });
    let before = delta.to_string();
    assert!(sanitize_value(&redactor, &mut delta).is_ok());
    assert_eq!(delta.to_string(), before);
}

#[test]
fn custom_tool_identity_or_arguments_with_secret_overlap_fail_closed() {
    let redactor: Option<ErrorRedactor> =
        Some(Arc::new(|value: &str| value.replace("xy", "[redacted]")));
    for delta in [
        json!({"tool_calls":[{"id":"call_xy","function":{"name":"apply_patch","arguments":"{}"}}]}),
        json!({"tool_calls":[{"id":"call_123","function":{"name":"xylophone","arguments":"{}"}}]}),
        json!({"tool_calls":[{"id":"call_123","function":{"name":"apply_patch","arguments":"{\"value\":\"xy\"}"}}]}),
    ] {
        let mut delta = delta;
        let error = match sanitize_value(&redactor, &mut delta) {
            Ok(()) => panic!("secret-bearing tool call was accepted"),
            Err(error) => error.to_string(),
        };
        assert_eq!(
            error,
            "custom provider tool call contained a configured secret"
        );
    }
}

struct ShortSecretStreamRedactor {
    pending: String,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

impl StreamingTextRedactor for ShortSecretStreamRedactor {
    fn push(&mut self, text: &str, flush: bool) -> Result<String, String> {
        self.pending.push_str(text);
        if flush {
            if self.pending.contains("xy") {
                return Err("short configured secret overlap".to_owned());
            }
            return Ok(std::mem::take(&mut self.pending));
        }
        let cut = self.pending.len().saturating_sub(2);
        let output = self.pending[..cut].to_owned();
        self.pending = self.pending[cut..].to_owned();
        if output.contains("xy") {
            Err("short configured secret overlap".to_owned())
        } else {
            Ok(output)
        }
    }

    fn cancel(&mut self) {
        self.pending.clear();
        self.cancelled
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn short_secret_at_completed_tool_boundary_fails_stream_and_terminates_iteration() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => panic!("loopback listener failed: {error}"),
    };
    let address = match listener.local_addr() {
        Ok(address) => address,
        Err(error) => panic!("loopback address unavailable: {error}"),
    };
    let server = thread::spawn(move || {
        let (mut socket, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) => panic!("loopback accept failed: {error}"),
        };
        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let count = match socket.read(&mut buffer) {
                Ok(count) => count,
                Err(error) => panic!("loopback request read failed: {error}"),
            };
            assert_ne!(count, 0);
            request.extend_from_slice(&buffer[..count]);
        }
        let body = concat!(
            "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"safe xy\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-safe\",\"type\":\"function\",\"function\":{\"name\":\"apply_patch\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"model\":\"selected\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        if let Err(error) = socket.write_all(response.as_bytes()) {
            panic!("loopback response write failed: {error}");
        }
    });
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let redactor_cancelled = Arc::clone(&cancelled);
    let provider = match RigChatProvider::custom_with_error_redactor(
        &format!("http://{address}/v1"),
        HeaderMap::new(),
        Arc::new(str::to_owned),
        Arc::new(move || {
            Box::new(ShortSecretStreamRedactor {
                pending: String::new(),
                cancelled: Arc::clone(&redactor_cancelled),
            })
        }),
    ) {
        Ok(provider) => provider,
        Err(error) => panic!("custom provider configuration failed: {error}"),
    };
    let request = json!({
        "model":"selected",
        "messages":[{"role":"user","content":"run the tool"}],
        "tools":[{"type":"function","function":{"name":"apply_patch","parameters":{"type":"object","properties":{}}}}],
        "stream":true
    });
    let mut chunks = match ChatProvider::stream(
        &provider,
        &request,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ) {
        Ok(ChatReply::Stream(chunks)) => chunks,
        Ok(ChatReply::Status { status, .. }) => panic!("unexpected status reply: {status}"),
        Err(error) => panic!("custom provider stream failed: {error}"),
    };
    let safe = match chunks.next() {
        Some(Ok(chunk)) => chunk,
        Some(Err(error)) => panic!("safe prefix failed unexpectedly: {error}"),
        None => panic!("safe prefix was missing"),
    };
    assert_eq!(safe["choices"][0]["delta"]["content"], "safe ");
    let error = match chunks.next() {
        Some(Err(error)) => error.to_string(),
        Some(Ok(chunk)) => panic!("completed tool call escaped: {chunk}"),
        None => panic!("short secret did not fail before the tool call"),
    };
    assert_eq!(error, "short configured secret overlap");
    assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst));
    assert!(chunks.next().is_none());
    match server.join() {
        Ok(()) => {}
        Err(_) => panic!("loopback provider server panicked"),
    }
}

fn write_fixture(root: &std::path::Path) -> std::io::Result<PathBuf> {
    let worktree = root.join("worktree");
    std::fs::create_dir_all(worktree.join("src"))?;
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    std::fs::write(
        worktree.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"tiny\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::write(
        worktree.join("src/lib.rs"),
        "#[test]\nfn ok() {\n    assert_eq!(1 + 1, 2);\n}\n",
    )?;
    Ok(worktree)
}

fn private_temp() -> std::io::Result<PathBuf> {
    let base = std::env::temp_dir().join(format!("rig-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&base)?;
    let mut perms = std::fs::metadata(&base)?.permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
    std::fs::set_permissions(&base, perms)?;
    Ok(base)
}

#[tokio::test]
#[ignore]
async fn smoke_rig_tool_call() {
    let temp = match private_temp() {
        Ok(path) => path,
        Err(error) => panic!("private temp failed: {error}"),
    };
    let fixture = match write_fixture(&temp) {
        Ok(path) => path,
        Err(error) => panic!("fixture failed: {error}"),
    };
    let (worktree, package) = match std::env::var("SCARLETT_RIG_WORKTREE") {
        Ok(value) if !value.is_empty() => (
            PathBuf::from(value),
            env_or("SCARLETT_RIG_PACKAGE", "factory-sandbox"),
        ),
        _ => (fixture, "tiny".to_owned()),
    };
    let filter = match std::env::var("SCARLETT_RIG_FILTER") {
        Ok(value) if !value.is_empty() => Some(value),
        _ => None,
    };
    let receipt = match smoke(worktree, temp.clone(), package, filter).await {
        Ok(receipt) => receipt,
        Err(error) => panic!("rig smoke failed: {error}"),
    };
    let encoded = match serde_json::to_string_pretty(&receipt) {
        Ok(text) => text,
        Err(error) => panic!("receipt encoding failed: {error}"),
    };
    println!("{encoded}");
    if let Ok(path) = std::env::var("SCARLETT_RIG_RECEIPT")
        && !path.is_empty()
    {
        match std::fs::write(&path, format!("{encoded}\n")) {
            Ok(()) => {}
            Err(error) => panic!("receipt write failed for {path}: {error}"),
        }
    }
    assert_eq!(receipt.outcome["status"], json!("succeeded"), "{encoded}");
    let stdout = receipt.outcome["stdout"].as_str().unwrap_or("");
    assert!(stdout.contains("test result"), "{encoded}");
    if let Err(error) = std::fs::remove_dir_all(&temp) {
        panic!("temp cleanup failed: {error}");
    }
}

#[test]
fn rig_request_maps_engine_messages_and_tools() {
    let body = json!({
        "model": "loopback-replay",
        "messages": [
            {"role": "system", "content": "You are Scarlett."},
            {"role": "user", "content": "Run the tool."},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "run_cargo_test", "arguments": "{\"package\":\"tiny\"}"}}
            ]},
            {"role": "tool", "tool_call_id": "call_1", "content": "{\"status\":\"succeeded\"}"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "run_cargo_test",
                "description": "run tests",
                "parameters": {"type": "object", "properties": {"package": {"type": "string"}}}
            }
        }],
        "tool_choice": "auto",
        "stream": true
    });
    let (request, model) = match rig_request(&body) {
        Ok(request) => request,
        Err(error) => panic!("request mapping failed: {error}"),
    };
    assert_eq!(request.chat_history.len(), 4);
    assert!(
        matches!(request.chat_history[0].as_ref(), Message::System { content } if content == "You are Scarlett.")
    );
    assert!(matches!(
        request.chat_history[1].as_ref(),
        Message::User { .. }
    ));
    let Message::Assistant(assistant) = request.chat_history[2].as_ref() else {
        panic!("assistant message missing");
    };
    let calls = assistant.tool_calls().collect::<Vec<_>>();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].function.name.as_str(), "run_cargo_test");
    assert_eq!(calls[0].function.raw_arguments(), "{\"package\":\"tiny\"}");
    let Message::User { content } = request.chat_history[3].as_ref() else {
        panic!("tool result message missing");
    };
    assert!(matches!(
        content[0],
        rig_core::completion::message::UserContent::ToolResult(_)
    ));
    assert_eq!(request.tools.len(), 1);
    assert_eq!(request.tools[0].name.as_str(), "run_cargo_test");
    assert_eq!(request.tools[0].description, "run tests");
    assert_eq!(model, "loopback-replay");
}

#[test]
fn rig_stream_events_become_chat_chunks() {
    let part = rig_core::streaming::Part::new(0);
    let name = ToolName::new("run_cargo_test").unwrap_or_else(|_| unreachable!());
    for json in ["{\"package\":", "\"tiny\"}", "{\"package\":\"tiny\"}"] {
        assert!(
            stream_delta(StreamEvent::Arguments {
                part,
                json: json.to_owned()
            })
            .is_none()
        );
    }
    let call = ToolCall {
        id: CallId::from_wire("call_9"),
        function: ToolFunction::new(name, json!({"package": "tiny"})),
        native: None,
    };
    let chunk = stream_delta(StreamEvent::End {
        part,
        content: AssistantContent::ToolCall(call),
    })
    .map(chunk)
    .unwrap_or_else(|| panic!("no tool chunk"));
    assert_eq!(
        chunk["choices"][0]["delta"]["tool_calls"][0]["id"],
        json!("call_9")
    );
    assert_eq!(
        chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
        json!("run_cargo_test")
    );
    assert_eq!(
        chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
        json!("{\"package\":\"tiny\"}")
    );
}
