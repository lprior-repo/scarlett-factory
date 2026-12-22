use std::{error::Error, io::Write, time::Duration};

use rig_reqwest::reqwest::{self, Method, header};
use serde_json::{Value, json};

const BASE: &str = "http://127.0.0.1:4127";
const SESSIONS: &str = "/api/agent-controller/code/sessions";
const SESSION: &str = "/api/agent-controller/code/sessions/live-http-thread";

async fn record(
    client: &reqwest::Client,
    name: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, Box<dyn Error>> {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let mut request = client
        .request(method, format!("{BASE}{path}"))
        .header(header::ORIGIN, BASE);
    if let Some(body) = body {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body);
    }
    let response = request.send().await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    if status != 200 {
        eprintln!("{name}: HTTP {status}");
        return Err(format!("{name} ({path}): HTTP {status}: {text}").into());
    }
    eprintln!("{name}: HTTP {status}");
    Ok(serde_json::from_str(&text)?)
}

struct EventStream {
    response: reqwest::Response,
    pending: Vec<u8>,
    headers: Value,
    deadline: tokio::time::Instant,
}

impl EventStream {
    async fn connect(
        client: &reqwest::Client,
        base: &str,
        path: &str,
        deadline: tokio::time::Instant,
    ) -> Result<Self, Box<dyn Error>> {
        let response = tokio::time::timeout_at(
            deadline,
            client
                .get(format!("{base}{path}"))
                .header(header::ORIGIN, base)
                .header(header::ACCEPT, "text/event-stream")
                .send(),
        )
        .await??;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(format!("{path}: stream returned HTTP {status}").into());
        }
        let mut headers = serde_json::Map::new();
        for key in [
            "content-type",
            "cache-control",
            "connection",
            "x-accel-buffering",
        ] {
            headers.insert(
                key.to_owned(),
                json!(
                    response
                        .headers()
                        .get(key)
                        .and_then(|value| value.to_str().ok())
                ),
            );
        }
        Ok(Self {
            response,
            pending: Vec::new(),
            headers: Value::Object(headers),
            deadline,
        })
    }

    async fn frame(&mut self) -> Result<Value, Box<dyn Error>> {
        loop {
            if let Some(end) = self.pending.windows(2).position(|window| window == b"\n\n") {
                let frame = self.pending.drain(..end + 2).collect::<Vec<_>>();
                let frame = String::from_utf8_lossy(&frame[..frame.len() - 2]).into_owned();
                if let Some(data) = frame.strip_prefix("data: ") {
                    return Ok(serde_json::from_str(data)?);
                }
                if frame.starts_with(':') {
                    return Ok(Value::String(frame));
                }
                return Err(format!("unexpected SSE frame: {frame}").into());
            }
            let chunk = tokio::time::timeout_at(self.deadline, self.response.chunk()).await??;
            let Some(chunk) = chunk else {
                return Err("SSE ended before the expected frame".into());
            };
            self.pending.extend_from_slice(&chunk);
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let frame_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let json_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let stream_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let registered = record(
        &json_client,
        "register-provider",
        "/web/config/custom-providers",
        Some(json!({
            "name":"Live HTTP Oracle",
            "url":"http://127.0.0.1:4131/v1",
            "apiKey":"synthetic-fixture-key",
            "models":["echo"],
            "check":false
        })),
    )
    .await?;
    if registered["ok"] != true {
        return Err(format!("provider registration failed: {registered}").into());
    }
    let model = format!(
        "{}/echo",
        registered["provider"]["id"]
            .as_str()
            .ok_or("provider id missing")?
    );
    let created = record(
        &json_client,
        "create-session",
        SESSIONS,
        Some(json!({"resourceId":"local","sessionId":"live-http-thread","threadId":"live-http-thread"})),
    ).await?;
    if created
        != json!({
            "controllerId":"code",
            "sessionId":"live-http-thread",
            "resourceId":"local",
            "threadId":"live-http-thread"
        })
    {
        return Err(format!("unexpected session response: {created}").into());
    }
    let selected = record(
        &json_client,
        "select-model",
        &format!("{SESSION}/model"),
        Some(json!({"modelId":model})),
    )
    .await?;
    if selected != json!({"ok":true}) {
        return Err(format!("model selection failed: {selected}").into());
    }
    let mut display = EventStream::connect(
        &stream_client,
        BASE,
        &format!("{SESSION}/stream"),
        frame_deadline,
    )
    .await?;
    let mut events = EventStream::connect(
        &stream_client,
        BASE,
        &format!("{SESSION}/stream?displayState=false"),
        frame_deadline,
    )
    .await?;
    let display_bootstrap = vec![display.frame().await?, display.frame().await?];
    validate_display_bootstrap(&display_bootstrap)?;
    let event_bootstrap = events.frame().await?;
    validate_event_bootstrap(&event_bootstrap)?;
    let command = json!({"message":"live controller oracle"});
    let sent = record(
        &json_client,
        "send-message",
        &format!("{SESSION}/messages"),
        Some(command.clone()),
    )
    .await?;
    if sent != json!({"ok":true}) {
        return Err(format!("message send failed: {sent}").into());
    }
    let mut frames = Vec::new();
    loop {
        let event = events.frame().await?;
        let complete = validate_turn_event(&event)?;
        frames.push(event);
        if complete {
            break;
        }
    }
    let inactive_abort = record(
        &json_client,
        "inactive-abort",
        &format!("{SESSION}/abort"),
        Some(json!({})),
    )
    .await?;
    if inactive_abort != json!({"ok":true}) {
        return Err(format!("inactive abort failed: {inactive_abort}").into());
    }
    let transcript = record(
        &json_client,
        "transcript",
        &format!("{SESSION}/threads/live-http-thread/messages"),
        None,
    )
    .await?;
    std::io::stdout().write_all(
        serde_json::to_string(&json!({
            "created":created,
            "model":model,
            "selected":selected,
            "displayHeaders":display.headers,
            "displayBootstrap":display_bootstrap,
            "eventHeaders":events.headers,
            "eventBootstrap":event_bootstrap,
            "command":command,
            "sent":sent,
            "frames":frames,
            "inactiveAbort":inactive_abort,
            "transcript":transcript
        }))?
        .as_bytes(),
    )?;
    Ok(())
}

fn validate_display_bootstrap(frames: &[Value]) -> Result<(), Box<dyn Error>> {
    if frames.len() != 2
        || frames[0] != ": connected"
        || frames[1]["type"] != "display_state_changed"
    {
        return Err(format!("unexpected display bootstrap: {frames:?}").into());
    }
    Ok(())
}

fn validate_event_bootstrap(frame: &Value) -> Result<(), Box<dyn Error>> {
    if frame != ": connected" {
        return Err(format!("unexpected event bootstrap: {frame}").into());
    }
    Ok(())
}

fn validate_turn_event(event: &Value) -> Result<bool, Box<dyn Error>> {
    if event["type"] == "error" {
        return Err(format!("stream emitted error: {event}").into());
    }
    let complete = event["type"] == "agent_end";
    if complete && event["reason"] != "complete" {
        return Err(format!("turn ended unexpectedly: {event}").into());
    }
    Ok(complete)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    run().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn loopback_sse(body: &'static [u8], split_at: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            let headers = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(&body[..split_at]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            stream.write_all(&body[split_at..]).await.unwrap();
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn loopback_stream_handles_fragmented_bootstrap_and_json_frames() {
        let body = b": connected\n\ndata: {\"type\":\"display_state_changed\"}\n\n";
        let base = loopback_sse(body, 7).await;
        let client = reqwest::Client::new();
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        let frames = vec![stream.frame().await.unwrap(), stream.frame().await.unwrap()];
        validate_display_bootstrap(&frames).unwrap();
        assert_eq!(stream.headers["content-type"], "text/event-stream");
    }

    #[tokio::test]
    async fn loopback_stream_rejects_unexpected_bootstrap() {
        let base = loopback_sse(b": wrong\n\n", 4).await;
        let client = reqwest::Client::new();
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        let frame = stream.frame().await.unwrap();
        assert!(validate_event_bootstrap(&frame).is_err());
    }

    #[tokio::test]
    async fn loopback_stream_rejects_error_events_and_bad_sse_lines() {
        let base = loopback_sse(b"data: {\"type\":\"error\",\"message\":\"no\"}\n\n", 11).await;
        let client = reqwest::Client::new();
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert!(validate_turn_event(&stream.frame().await.unwrap()).is_err());

        let base = loopback_sse(b"event: message\n\n", 7).await;
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert!(stream.frame().await.is_err());

        let base = loopback_sse(
            b"data: {\"type\":\"agent_end\",\"reason\":\"failed\"}\n\n",
            9,
        )
        .await;
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert!(validate_turn_event(&stream.frame().await.unwrap()).is_err());
    }

    #[tokio::test]
    async fn loopback_stream_replaces_malformed_utf8_like_textdecoderstream() {
        let body = b"data: {\"type\":\"delta\",\"text\":\"\xff\"}\n\n";
        let base = loopback_sse(body, 33).await;
        let client = reqwest::Client::new();
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert_eq!(stream.frame().await.unwrap()["text"], "�");
        assert!(validate_turn_event(&json!({"type":"agent_end","reason":"complete"})).unwrap());
    }

    #[tokio::test]
    async fn loopback_stream_preserves_multibyte_utf8_split_across_chunks() {
        let body = b"data: {\"type\":\"delta\",\"text\":\"\xc3\xa9\"}\n\n";
        let split = body
            .windows(2)
            .position(|window| window == [0xc3, 0xa9])
            .unwrap()
            + 1;
        let base = loopback_sse(body, split).await;
        let client = reqwest::Client::new();
        let mut stream = EventStream::connect(
            &client,
            &base,
            "/stream",
            tokio::time::Instant::now() + Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert_eq!(stream.frame().await.unwrap()["text"], "é");
    }
}
