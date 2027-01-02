use super::*;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const DEADLINE: Duration = Duration::from_secs(2);
type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Exchange {
    path: String,
    headers: String,
    body: Value,
}

async fn receive(stream: &mut TcpStream) -> std::io::Result<Exchange> {
    let mut reader = BufReader::new(stream);
    let mut path = String::new();
    reader.read_line(&mut path).await?;
    let mut headers = String::new();
    let mut length = 0;
    for _ in 0..32 {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        let line = line.to_ascii_lowercase();
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse::<usize>().map_err(std::io::Error::other)?;
        }
        headers.push_str(&line);
    }
    if length > 16_384 {
        return Err(std::io::Error::other("test request exceeds 16 KiB"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok(Exchange {
        path,
        headers,
        body: serde_json::from_slice(&body).map_err(std::io::Error::other)?,
    })
}

async fn exchange(
    provider: &str,
    model: &str,
    system: &str,
    response: &str,
    reply: Value,
) -> Result<(StructuredResult<Option<String>>, Exchange), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let base = format!("{origin}/proxy{}/", if provider == "google" { "/v1beta" } else { "/v1" });
    let base = base.trim_end_matches('/');
    let response = format!(
        "HTTP/1.1 {response}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.to_string().len()
    );
    let http = RigHttp::with_pool_scope_no_redirects(origin, "structured", "fixture-key", provider)?;
    let target = ProviderTarget { provider, base, key: "fixture-key", model };
    let schema = Schema::try_from(json!({"type":"object","properties":{
        "items":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"object","properties":{
            "value":{"type":"string"}
        }}}
    }}))?;
    let request = CompletionRequest::new(UserContent::text("test prompt"))
        .messages([Message::system(system)]);
    let peer = async {
        let (mut stream, _) = listener.accept().await?;
        let captured = receive(&mut stream).await?;
        stream.write_all(response.as_bytes()).await?;
        Ok::<_, std::io::Error>(captured)
    };
    let (result, captured) = tokio::time::timeout(
        DEADLINE,
        async { tokio::join!(dispatch(&http, target, request, schema, system), peer) },
    ).await?;
    Ok((result, captured?))
}

#[tokio::test]
async fn gemini_uses_native_json_schema_and_excludes_thought_parts() -> TestResult {
    let (result, captured) = exchange("google", "models/gemini-2.5-flash", "system", "200 OK", json!({
        "candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[
            {"thought":true,"text":"private reasoning"},{"text":"{\"items\":"},{"text":"[]}"}
        ]}}]
    })).await?;
    assert_eq!(result?.as_deref(), Some("{\"items\":[]}"));
    assert_eq!(captured.path.trim(), "POST /proxy/v1beta/models/gemini-2.5-flash:generateContent HTTP/1.1");
    assert!(captured.headers.contains("x-goog-api-key: fixture-key"));
    assert_eq!(captured.body["systemInstruction"]["parts"][0]["text"], "system");
    assert_eq!(captured.body["generationConfig"]["responseMimeType"], "application/json");
    assert_eq!(captured.body["generationConfig"]["responseJsonSchema"]["properties"]["items"]["maxItems"], 2);
    Ok(())
}

#[tokio::test]
async fn gemini_rejects_safety_stops_without_leaking_provider_text() -> TestResult {
    for reply in [
        json!({"promptFeedback":{"blockReason":"SAFETY"}}),
        json!({"candidates":[{"finishReason":"SAFETY","content":{"role":"model","parts":[{"text":"private fixture"}]}}]}),
    ] {
        let (result, _) = exchange("google", "gemini-2.5-flash", "system", "200 OK", reply).await?;
        assert_eq!(result, Err(StructuredError::InvalidResponse));
    }
    Ok(())
}

#[tokio::test]
async fn deepseek_uses_json_object_and_preserves_empty_reply() -> TestResult {
    let (result, captured) = exchange("deepseek", "deepseek-chat", "system", "200 OK", json!({
        "object":"chat.completion","choices":[{"index":0,"finish_reason":"stop",
        "message":{"role":"assistant","content":null,"reasoning_content":"private reasoning"}}],"error":null
    })).await?;
    assert_eq!(result?, None);
    assert_eq!(captured.path.trim(), "POST /proxy/v1/chat/completions HTTP/1.1");
    assert!(captured.headers.contains("authorization: bearer fixture-key"));
    assert_eq!(captured.body["response_format"], json!({"type":"json_object"}));
    assert!(captured.body["messages"].as_array().is_some_and(|messages| messages.iter().any(|entry| {
        entry["role"] == "system" && entry["content"].as_str().is_some_and(|text| text.contains("\"minItems\":2"))
    })));
    Ok(())
}

#[tokio::test]
async fn compatible_chat_requires_nested_properties_and_rejects_in_band_errors() -> TestResult {
    let choice = json!({"index":0,"finish_reason":"stop","message":{
        "role":"assistant","content":"{}"
    }});
    for (error, expected) in [
        (Value::Null, Ok(Some("{}".to_owned()))),
        (json!({"message":"private provider detail"}), Err(StructuredError::InvalidResponse)),
    ] {
        let (result, captured) = exchange("compatible", "example", "system", "200 OK", json!({
            "object":"chat.completion","choices":[choice.clone()],"error":error
        })).await?;
        assert_eq!(result, expected);
        let nested = &captured.body["response_format"]["json_schema"]["schema"]["properties"]["items"]["items"];
        assert_eq!(nested["required"], json!(["value"]));
        assert_eq!(nested["additionalProperties"], false);
    }
    Ok(())
}

#[tokio::test]
async fn static_system_prompt_caching_applies_at_threshold_for_anthropic_and_openai() -> TestResult {
    let oversized_system = "s".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES);
    for system in ["short", oversized_system.as_str()] {
        let (anthropic, captured) = exchange("anthropic", "claude-sonnet-4-6", system, "200 OK", json!({
            "type":"message","role":"assistant","stop_reason":"end_turn",
            "content":[{"type":"text","text":"{}"}]
        })).await?;
        assert_eq!(anthropic?.as_deref(), Some("{}"));
        assert_eq!(captured.path.trim(), "POST /proxy/v1/messages HTTP/1.1");
        assert!(captured.headers.contains("x-api-key: fixture-key"));
        let hint = &captured.body["output_config"]["format"]["schema"]["properties"]["items"];
        assert!(hint.get("maxItems").is_none());
        assert_eq!(hint["description"], "Array length: exactly 2.");
        let long = system.len() >= STATIC_SYSTEM_CACHE_MIN_BYTES;
        assert_eq!(captured.body["system"][0].get("cache_control").is_some(), long);
        assert!(captured.body["messages"][0]["content"][0].get("cache_control").is_none());

        let (openai, captured) = exchange("openai", "gpt-5", system, "200 OK", json!({
            "object":"response","status":"completed","output":[{"type":"message","id":"m1",
            "role":"assistant","content":[{"type":"output_text","text":"{}"}]}]
        })).await?;
        assert_eq!(openai?.as_deref(), Some("{}"));
        assert_eq!(captured.path.trim(), "POST /proxy/v1/responses HTTP/1.1");
        assert_eq!(captured.body["text"]["format"]["type"], "json_schema");
        let key = captured.body["prompt_cache_key"].as_str();
        assert_eq!(key.is_some(), long);
        if let Some(key) = key {
            assert!(key.starts_with("scarlett-structured-") && key.len() <= 64);
        }
    }
    Ok(())
}

#[tokio::test]
async fn retired_scarlett_selection_is_rejected_before_request() {
    let error = structured_output_text("scarlett/model", "system", "user", json!({}))
        .await
        .expect_err("retired providers must not be contacted");
    let expected = StructuredError::RetiredProvider {
        provider: "scarlett".to_owned(),
        model: "scarlett/model".to_owned(),
    };
    assert_eq!(error, expected);
    assert_eq!(
        unknown_provider_error("scarlett", "scarlett/model"),
        Some(expected)
    );
}

#[tokio::test]
async fn redirects_are_not_followed_and_oversized_bodies_are_refused() -> Result<(), String> {
    use crate::turn::rig_http::once::MAX_ONCE_BODY_BYTES;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| error.to_string())?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let size = MAX_ONCE_BODY_BYTES + 2;
    let oversized = format!("\"{}\"", "x".repeat(MAX_ONCE_BODY_BYTES));
    let replies = [
        format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{address}/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{oversized}"
        ),
    ];
    let server = tokio::spawn(async move {
        for reply in replies {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).await;
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    let http = RigHttp::with_pool_scope_no_redirects(format!("http://{address}"), "structured", "test-key", "test")
        .map_err(|error| error.to_string())?;
    let wire = WireRequest {
        path: "/".to_owned(),
        headers: Default::default(),
        body: Value::Null,
    };
    assert_eq!(
        send_receipt(&http, &wire).await.err(),
        Some(StructuredError::ProviderStatus(302))
    );
    assert_eq!(
        send_receipt(&http, &wire).await.err(),
        Some(StructuredError::ProviderFailed)
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn silent_provider_is_abandoned_at_the_request_timeout() -> Result<(), String> {
    use std::time::Duration;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| error.to_string())?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let silent = tokio::spawn(async move {
        let _accepted = listener.accept().await;
        std::future::pending::<()>().await;
    });
    let http = RigHttp::with_timeouts(
        format!("http://{address}"),
        Duration::from_secs(5),
        Duration::from_millis(200),
        Duration::from_millis(200),
    )
    .map_err(|error| error.to_string())?;
    let wire = WireRequest {
        path: "/chat/completions".to_owned(),
        headers: Default::default(),
        body: Value::Null,
    };
    let outcome = tokio::time::timeout(Duration::from_secs(10), send_receipt(&http, &wire))
        .await
        .map_err(|_| "the silent provider was not abandoned".to_owned())?;
    silent.abort();
    assert_eq!(outcome.err(), Some(StructuredError::ProviderFailed));
    Ok(())
}
