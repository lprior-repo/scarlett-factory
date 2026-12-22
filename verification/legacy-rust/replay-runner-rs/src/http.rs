use std::time::{Duration, Instant};

use futures_util::stream::StreamExt;
use reqwest::{Client, Response};
use tokio::time::timeout;

use crate::error::ReplayError;
use crate::plan::ReplayPlan;
use crate::report::Receipt;
use crate::sse::{SseEvent, SseParser};

pub fn build_client() -> Result<Client, ReplayError> {
    Client::builder()
        .build()
        .map_err(|error| ReplayError::Client {
            message: error.to_string(),
        })
}

pub fn join_url(base_url: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

pub async fn wait_ready(
    client: &Client,
    plan: &ReplayPlan,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let url = join_url(&plan.base_url, &plan.readiness_path);
    let poll = Duration::from_millis(plan.ready_poll_ms.max(1));
    let budget = Duration::from_millis(plan.ready_timeout_ms);
    let deadline = Instant::now() + budget;
    let mut attempts: u32 = 0;
    let probed = timeout(budget, async {
        let mut last: Option<(u16, u32)> = None;
        while Instant::now() < deadline {
            attempts += 1;
            if let Ok(response) = client.get(&url).send().await {
                let status = response.status();
                if status.is_success() {
                    last = Some((status.as_u16(), attempts));
                    break;
                }
            }
            tokio::time::sleep(poll).await;
        }
        last
    })
    .await;
    match probed {
        Ok(Some((status, attempts))) => {
            receipts.push(Receipt::Ready { status, attempts });
            Ok(())
        }
        _ => Err(ReplayError::ReadinessTimeout {
            millis: plan.ready_timeout_ms,
            attempts,
        }),
    }
}

pub async fn post_intake(
    client: &Client,
    plan: &ReplayPlan,
    receipts: &mut Vec<Receipt>,
) -> Result<Response, ReplayError> {
    let url = join_url(&plan.base_url, &plan.intake_path);
    let response = client
        .post(&url)
        .timeout(std::time::Duration::from_millis(plan.stream_timeout_ms))
        .json(&plan.intake_body)
        .send()
        .await
        .map_err(|error| ReplayError::IntakeRequest {
            message: error.to_string(),
        })?;
    let status = response.status().as_u16();
    receipts.push(Receipt::IntakePost {
        status,
        request_body: plan.intake_body.clone(),
    });
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(ReplayError::IntakeStatus { status })
    }
}

pub struct SseReader {
    response: Response,
    buffer: Vec<u8>,
    parser: SseParser,
    done: bool,
}

impl SseReader {
    #[must_use]
    pub fn new(response: Response) -> Self {
        Self {
            response,
            buffer: Vec::new(),
            parser: SseParser::new(),
            done: false,
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<SseEvent>, ReplayError> {
        loop {
            while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line = self.buffer.drain(..=newline).collect::<Vec<u8>>();
                let text = decode_line(&line);
                if let Some(event) = self.parser.feed(&text) {
                    return Ok(Some(event));
                }
            }
            if self.done {
                return Ok(self.parser.finish());
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => self.buffer.extend_from_slice(&chunk),
                Ok(None) => self.done = true,
                Err(error) => {
                    return Err(ReplayError::Stream {
                        message: error.to_string(),
                    });
                }
            }
        }
    }
}

pub fn event_data_type(event: &SseEvent) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(&event.data)
        .ok()?
        .get("type")?
        .as_str()
        .map(str::to_owned)
}

pub async fn open_stream(
    client: &Client,
    plan: &ReplayPlan,
    path: &str,
    receipts: &mut Vec<Receipt>,
) -> Result<SseReader, ReplayError> {
    let url = join_url(&plan.base_url, path);
    let response = timeout(
        Duration::from_millis(plan.stream_timeout_ms),
        client.get(&url).send(),
    )
    .await
    .map_err(|_| ReplayError::Stream {
        message: format!("open stream timed out after {}ms", plan.stream_timeout_ms),
    })?
    .map_err(|error| ReplayError::Stream {
        message: format!("open stream failed: {error}"),
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(ReplayError::Stream {
            message: format!("open stream returned status {}", status.as_u16()),
        });
    }
    receipts.push(Receipt::IntakePost {
        status: status.as_u16(),
        request_body: serde_json::json!({"path": path}),
    });
    Ok(SseReader::new(response))
}

pub async fn read_until(
    reader: &mut SseReader,
    plan: &ReplayPlan,
    stop_type: &str,
    receipts: &mut Vec<Receipt>,
    events: &mut Vec<SseEvent>,
) -> Result<bool, ReplayError> {
    let budget = Duration::from_millis(plan.stream_timeout_ms);
    loop {
        let next = match timeout(budget, reader.next_event()).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(ReplayError::Stream {
                    message: format!(
                        "SSE stream timed out after {}ms waiting for {stop_type}",
                        plan.stream_timeout_ms
                    ),
                });
            }
        };
        let Some(event) = next else {
            return Ok(false);
        };
        let stopped = event_data_type(&event).as_deref() == Some(stop_type);
        receipts.push(Receipt::SseEvent {
            name: event.name.clone(),
            data: event.data.clone(),
        });
        events.push(event);
        if stopped {
            return Ok(true);
        }
    }
}

pub async fn post_prepare(
    client: &Client,
    plan: &ReplayPlan,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let Some(path) = plan.prepare_path.as_deref() else {
        return Err(ReplayError::InvalidPlan {
            message: String::from("prepare_path is missing"),
        });
    };
    let body = plan
        .prepare_body
        .clone()
        .unwrap_or_else(|| serde_json::json!({}));
    let url = join_url(&plan.base_url, path);
    let response = client
        .post(&url)
        .timeout(Duration::from_millis(plan.stream_timeout_ms))
        .json(&body)
        .send()
        .await
        .map_err(|error| ReplayError::ReadApi {
            message: error.to_string(),
        })?;
    let status = response.status().as_u16();
    receipts.push(Receipt::PreparePost {
        status,
        request_body: body,
    });
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(ReplayError::PrepareStatus { status })
    }
}

pub async fn post_approval(
    client: &Client,
    plan: &ReplayPlan,
    body: &serde_json::Value,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let Some(path) = plan.approval_path.as_deref() else {
        return Err(ReplayError::InvalidPlan {
            message: String::from("approval_path is missing"),
        });
    };
    let url = join_url(&plan.base_url, path);
    let response = client
        .post(&url)
        .timeout(Duration::from_millis(plan.stream_timeout_ms))
        .json(body)
        .send()
        .await
        .map_err(|error| ReplayError::Approval {
            message: error.to_string(),
        })?;
    let status = response.status().as_u16();
    receipts.push(Receipt::ApprovalPost {
        status,
        request_body: body.clone(),
    });
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(ReplayError::ApprovalStatus { status })
    }
}

pub async fn get_json(
    client: &Client,
    plan: &ReplayPlan,
    path: &str,
    receipts: &mut Vec<Receipt>,
) -> Result<serde_json::Value, ReplayError> {
    let url = join_url(&plan.base_url, path);
    let response = client
        .get(&url)
        .timeout(Duration::from_millis(plan.stream_timeout_ms))
        .send()
        .await
        .map_err(|error| ReplayError::ReadApi {
            message: error.to_string(),
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(ReplayError::ReadStatus {
            status: status.as_u16(),
        });
    }
    let body = response
        .json::<serde_json::Value>()
        .await
        .map_err(|error| ReplayError::ReadApi {
            message: error.to_string(),
        })?;
    receipts.push(Receipt::ApiRead {
        path: path.to_owned(),
        body: body.clone(),
    });
    Ok(body)
}

pub async fn read_sse(
    intake: &mut Option<Response>,
    plan: &ReplayPlan,
    receipts: &mut Vec<Receipt>,
    events: &mut Vec<SseEvent>,
) -> Result<(), ReplayError> {
    let Some(response) = intake.take() else {
        return Err(ReplayError::StreamUnavailable {
            message: String::from("intake response is missing"),
        });
    };
    let budget = Duration::from_millis(plan.stream_timeout_ms);
    match timeout(budget, stream_sse(response, receipts, events)).await {
        Ok(result) => result,
        Err(_) => {
            if events.is_empty() {
                Err(ReplayError::Stream {
                    message: format!("SSE stream timed out after {}ms", plan.stream_timeout_ms),
                })
            } else {
                Ok(())
            }
        }
    }
}

async fn stream_sse(
    response: Response,
    receipts: &mut Vec<Receipt>,
    events: &mut Vec<SseEvent>,
) -> Result<(), ReplayError> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut parser = SseParser::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| ReplayError::Stream {
            message: error.to_string(),
        })?;
        buffer.extend_from_slice(&chunk);
        while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
            let line = buffer.drain(..=newline).collect::<Vec<u8>>();
            let text = decode_line(&line);
            if let Some(event) = parser.feed(&text) {
                receipts.push(Receipt::SseEvent {
                    name: event.name.clone(),
                    data: event.data.clone(),
                });
                events.push(event);
            }
        }
    }
    if let Some(event) = parser.finish() {
        receipts.push(Receipt::SseEvent {
            name: event.name.clone(),
            data: event.data.clone(),
        });
        events.push(event);
    }
    Ok(())
}

fn decode_line(line: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(line).into_owned();
    if text.ends_with('\n') {
        text.pop();
    }
    if text.ends_with('\r') {
        text.pop();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{build_client, decode_line, open_stream, read_until};
    use crate::plan::ReplayPlan;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use tokio::time::Duration;

    #[test]
    fn decode_line_strips_line_terminators() {
        assert_eq!(decode_line(b"event: x\n"), "event: x");
        assert_eq!(decode_line(b"data: y\r\n"), "data: y");
        assert_eq!(decode_line(b"\n"), "");
        assert_eq!(decode_line(b"\r\n"), "");
        assert_eq!(decode_line(b"bare"), "bare");
    }

    fn plan_for(base_url: &str) -> ReplayPlan {
        ReplayPlan {
            base_url: base_url.to_owned(),
            db_url: String::new(),
            server_command: Vec::new(),
            workdir: std::env::temp_dir(),
            result_sql: String::new(),
            readiness_path: String::from("/health"),
            intake_path: String::from("/intake"),
            intake_body: json!({}),
            tool_call_event: String::from("tool_call"),
            approval_event: String::from("approval_decision"),
            ready_timeout_ms: 1_000,
            ready_poll_ms: 10,
            stream_timeout_ms: 500,
            row_wait_ms: 0,
            prepare_path: None,
            prepare_body: None,
            stream_path: None,
            approval_path: None,
            approval_body: None,
            read_path: None,
            stream_end_type: String::from("agent_end"),
            approval_request_type: String::from("tool_approval_required"),
            row_contains: Vec::new(),
        }
    }

    #[tokio::test]
    async fn slow_stream_survives_past_the_open_timeout() -> Result<(), Box<dyn std::error::Error>>
    {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base_url = format!("http://{}", listener.local_addr()?);
        let server = thread::spawn(move || -> Result<(), std::io::Error> {
            let (mut socket, _) = listener.accept()?;
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request);
            socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )?;
            for (index, kind) in ["bootstrap", "tick", "tick", "done"].iter().enumerate() {
                if index > 0 {
                    thread::sleep(Duration::from_millis(300));
                }
                let line = format!("data: {{\"type\":\"{kind}\"}}\n\n");
                if socket.write_all(line.as_bytes()).is_err() {
                    return Ok(());
                }
                socket.flush()?;
            }
            Ok(())
        });

        let plan = plan_for(&base_url);
        let client = build_client()?;
        let mut receipts = Vec::new();
        let mut events = Vec::new();
        let mut reader = open_stream(&client, &plan, "/stream", &mut receipts).await?;
        let found = read_until(&mut reader, &plan, "done", &mut receipts, &mut events).await?;
        assert!(found, "the stop event must arrive after 900ms");
        server.join().map_err(|_| "stub thread panicked")??;
        Ok(())
    }
}
