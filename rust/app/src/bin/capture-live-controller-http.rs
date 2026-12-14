use std::{error::Error, time::Duration};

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
}

impl EventStream {
    async fn connect(client: &reqwest::Client, path: &str) -> Result<Self, Box<dyn Error>> {
        let response = client
            .get(format!("{BASE}{path}"))
            .header(header::ORIGIN, BASE)
            .header(header::ACCEPT, "text/event-stream")
            .send()
            .await?;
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
        })
    }

    async fn frame(&mut self) -> Result<Value, Box<dyn Error>> {
        loop {
            if let Some(end) = self.pending.windows(2).position(|window| window == b"\n\n") {
                let frame = self.pending.drain(..end + 2).collect::<Vec<_>>();
                let frame = String::from_utf8(frame[..frame.len() - 2].to_vec())?;
                if let Some(data) = frame.strip_prefix("data: ") {
                    return Ok(serde_json::from_str(data)?);
                }
                return Ok(Value::String(frame));
            }
            let chunk =
                tokio::time::timeout(Duration::from_secs(15), self.response.chunk()).await??;
            let Some(chunk) = chunk else {
                return Err("SSE ended before the expected frame".into());
            };
            self.pending.extend_from_slice(&chunk);
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let registered = record(
        &client,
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
        &client,
        "create-session",
        SESSIONS,
        Some(json!({"resourceId":"local","sessionId":"live-http-thread","threadId":"live-http-thread"})),
    ).await?;
    let selected = record(
        &client,
        "select-model",
        &format!("{SESSION}/model"),
        Some(json!({"modelId":model})),
    )
    .await?;
    let mut display = EventStream::connect(&client, &format!("{SESSION}/stream")).await?;
    let mut events =
        EventStream::connect(&client, &format!("{SESSION}/stream?displayState=false")).await?;
    let display_bootstrap = vec![display.frame().await?, display.frame().await?];
    if display_bootstrap[0] != ": connected"
        || display_bootstrap[1]["type"] != "display_state_changed"
    {
        return Err(format!("unexpected display bootstrap: {display_bootstrap:?}").into());
    }
    let event_bootstrap = events.frame().await?;
    if event_bootstrap != ": connected" {
        return Err(format!("unexpected event bootstrap: {event_bootstrap}").into());
    }
    let command = json!({"message":"live controller oracle"});
    let sent = record(
        &client,
        "send-message",
        &format!("{SESSION}/messages"),
        Some(command.clone()),
    )
    .await?;
    let mut frames = Vec::new();
    loop {
        let event = events.frame().await?;
        if event["type"] == "error" {
            return Err(format!("stream emitted error: {event}").into());
        }
        let complete = event["type"] == "agent_end";
        if complete && event["reason"] != "complete" {
            return Err(format!("turn ended unexpectedly: {event}").into());
        }
        frames.push(event);
        if complete {
            break;
        }
    }
    let inactive_abort = record(
        &client,
        "inactive-abort",
        &format!("{SESSION}/abort"),
        Some(json!({})),
    )
    .await?;
    let transcript = record(
        &client,
        "transcript",
        &format!("{SESSION}/threads/live-http-thread/messages"),
        None,
    )
    .await?;
    println!(
        "{}",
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
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    run().await
}
