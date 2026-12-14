use std::{error::Error, time::Duration};

use futures_util::StreamExt;
use rig_reqwest::reqwest::{self, Method, header};
use serde_json::{Value, json};
use url::Url;

const SESSIONS: &str = "/api/agent-controller/code/sessions";

fn base_url() -> Result<String, Box<dyn Error>> {
    let raw = std::env::var("BASE").unwrap_or_else(|_| {
        format!(
            "http://127.0.0.1:{}",
            std::env::var("CAPTURE_HTTP_PORT").unwrap_or_else(|_| "4127".to_owned())
        )
    });
    let parsed = Url::parse(&raw)?;
    if parsed.scheme() != "http"
        || parsed.host_str() != Some("127.0.0.1")
        || parsed.port().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("capture requires a loopback HTTP base URL with an explicit port".into());
    }
    Ok(raw.trim_end_matches('/').to_owned())
}

fn suspension(session: &str) -> String {
    format!("{SESSIONS}/{session}/tool-suspension")
}

fn parse_body(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

struct RequestHeaders<'a> {
    content_type: Option<&'a str>,
    origin: Option<&'a str>,
}

async fn record(
    client: &reqwest::Client,
    base: &str,
    name: &str,
    method: Method,
    path: &str,
    body: Option<&str>,
    headers: RequestHeaders<'_>,
) -> Result<Value, Box<dyn Error>> {
    let mut request = client.request(method, format!("{base}{path}"));
    if let Some(content_type) = headers.content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    if let Some(origin) = headers.origin {
        request = request.header(header::ORIGIN, origin);
    }
    if let Some(body) = body {
        request = request.body(body.to_owned());
    }
    let response = request.send().await?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let raw = response.text().await?;
    Ok(json!({
        "name": name,
        "status": status,
        "contentType": content_type,
        "body": parse_body(&raw),
        "raw": raw,
    }))
}

async fn post(
    client: &reqwest::Client,
    base: &str,
    name: &str,
    path: &str,
    body: &str,
    content_type: &str,
    origin: Option<&str>,
) -> Result<Value, Box<dyn Error>> {
    record(
        client,
        base,
        name,
        Method::POST,
        path,
        Some(body),
        RequestHeaders {
            content_type: Some(content_type),
            origin,
        },
    )
    .await
}

async fn post_json(
    client: &reqwest::Client,
    base: &str,
    name: &str,
    path: &str,
    body: &Value,
) -> Result<Value, Box<dyn Error>> {
    post(
        client,
        base,
        name,
        path,
        &serde_json::to_string(body)?,
        "application/json",
        None,
    )
    .await
}

fn boundary(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|pair| pair == b"\n\n")
}

async fn capture_stream(
    client: &reqwest::Client,
    base: &str,
    name: &str,
    path: &str,
    frame_limit: usize,
    settle_ms: u64,
) -> Value {
    let response = match client
        .get(format!("{base}{path}"))
        .header(header::ACCEPT, "text/event-stream")
        .timeout(Duration::from_millis(settle_ms))
        .send()
        .await
    {
        Ok(response) => response,
        Err(_) => {
            return json!({"name": name, "status": 0, "contentType": "", "frames": []});
        }
    };
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut frames = Vec::new();
    let collect = async {
        while frames.len() < frame_limit {
            let Some(chunk) = stream.next().await else {
                break;
            };
            let Ok(chunk) = chunk else {
                break;
            };
            buffer.extend_from_slice(&chunk);
            while let Some(position) = boundary(&buffer) {
                let mut frame: Vec<u8> = buffer.drain(..position + 2).collect();
                frame.truncate(frame.len() - 2);
                if !frame.iter().all(u8::is_ascii_whitespace) {
                    frames.push(String::from_utf8_lossy(&frame).into_owned());
                    if frames.len() == frame_limit {
                        break;
                    }
                }
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(settle_ms), collect).await;
    drop(stream);
    json!({"name": name, "status": status, "contentType": content_type, "frames": frames})
}

async fn run() -> Result<(), Box<dyn Error>> {
    let base = base_url()?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut requests = Vec::new();
    let mut streams = Vec::new();

    for (name, session, tool_call, run_id, resume_data) in [
        (
            "ts_resume_ok",
            "ts-glm-r1",
            "ts-glm-call-1",
            None,
            Some(json!({"answer":"yes"})),
        ),
        (
            "ts_runid_match",
            "ts-glm-r2",
            "ts-glm-call-2",
            Some("ts-glm-r2-run-1"),
            Some(Value::Null),
        ),
        (
            "ts_runid_mismatch",
            "ts-glm-mismatch",
            "ts-glm-call-3",
            Some("ts-glm-wrong-run"),
            Some(Value::Null),
        ),
        (
            "ts_foreign_toolcall",
            "ts-glm-foreigntool",
            "ts-glm-call-other",
            None,
            Some(Value::Null),
        ),
        (
            "ts_none",
            "ts-glm-none",
            "ts-glm-call-1",
            None,
            Some(Value::Null),
        ),
        (
            "ts_cold",
            "ts-glm-cold",
            "ts-glm-call-1",
            None,
            Some(Value::Null),
        ),
    ] {
        let mut payload = serde_json::Map::new();
        payload.insert("toolCallId".to_owned(), json!(tool_call));
        if let Some(run_id) = run_id {
            payload.insert("runId".to_owned(), json!(run_id));
        }
        if let Some(resume_data) = resume_data {
            payload.insert("resumeData".to_owned(), resume_data);
        }
        requests.push(
            post_json(
                &client,
                &base,
                name,
                &suspension(session),
                &Value::Object(payload),
            )
            .await?,
        );
    }

    requests.push(
        record(
            &client,
            &base,
            "ts_live_session_create",
            Method::POST,
            SESSIONS,
            Some(r#"{"resourceId":"local","sessionId":"ts-glm-live-session","threadId":"ts-glm-live-session"}"#),
            RequestHeaders {
                content_type: Some("application/json"),
                origin: None,
            },
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_live_session",
            &suspension("ts-glm-live-session"),
            &json!({"toolCallId":"ts-glm-call-1","resumeData":null}),
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_never_started",
            &suspension("ts-glm-never"),
            &json!({"toolCallId":"ts-glm-call-1","resumeData":null}),
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_unknown_controller",
            "/api/agent-controller/unknown/sessions/ts-glm-none/tool-suspension",
            &json!({"toolCallId":"ts-glm-call-1","resumeData":null}),
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_foreign_thread",
            &suspension("ts-glm-foreign"),
            &json!({"toolCallId":"ts-glm-call-1","resumeData":null}),
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_unreachable",
            &suspension("ts-glm-unreachable"),
            &json!({"toolCallId":"ts-glm-call-1","resumeData":null}),
        )
        .await?,
    );

    for (name, body) in [
        ("ts_empty_body", "{}".to_owned()),
        (
            "ts_toolcallid_number",
            serde_json::to_string(&json!({"toolCallId":5,"resumeData":null}))?,
        ),
        (
            "ts_toolcallid_empty",
            serde_json::to_string(&json!({"toolCallId":"","resumeData":null}))?,
        ),
        (
            "ts_runid_number",
            serde_json::to_string(
                &json!({"toolCallId":"ts-glm-call-1","runId":5,"resumeData":null}),
            )?,
        ),
        (
            "ts_runid_empty",
            serde_json::to_string(
                &json!({"toolCallId":"ts-glm-call-1","runId":"","resumeData":null}),
            )?,
        ),
        (
            "ts_requestcontext_number",
            serde_json::to_string(
                &json!({"toolCallId":"ts-glm-call-1","resumeData":null,"requestContext":5}),
            )?,
        ),
        (
            "ts_missing_resumedata",
            serde_json::to_string(&json!({"toolCallId":"ts-glm-call-1"}))?,
        ),
        ("ts_malformed", r#"{"toolCallId":"x""#.to_owned()),
        ("ts_garbage", "not json".to_owned()),
        ("ts_root_null", "null".to_owned()),
        ("ts_root_array", "[]".to_owned()),
    ] {
        requests.push(
            post(
                &client,
                &base,
                name,
                &suspension("ts-glm-none"),
                &body,
                "application/json",
                None,
            )
            .await?,
        );
    }
    requests.push(
        post(
            &client,
            &base,
            "ts_no_content_type",
            &suspension("ts-glm-none"),
            r#"{"toolCallId":"ts-glm-call-1","resumeData":null}"#,
            "text/plain",
            None,
        )
        .await?,
    );
    for (name, size) in [
        ("ts_oversize", 5 * 1024 * 1024),
        ("ts_2mib", 2 * 1024 * 1024),
    ] {
        let padding = "x".repeat(size);
        let body = serde_json::to_string(
            &json!({"toolCallId":"ts-glm-call-1","resumeData":{"pad":padding}}),
        )?;
        requests.push(
            post(
                &client,
                &base,
                name,
                &suspension("ts-glm-none"),
                &body,
                "application/json",
                None,
            )
            .await?,
        );
    }
    requests.push(
        record(
            &client,
            &base,
            "ts_scope",
            Method::POST,
            &format!("{}?sessionScope=retired", suspension("ts-glm-none")),
            Some(r#"{"toolCallId":"ts-glm-call-1","resumeData":null}"#),
            RequestHeaders {
                content_type: Some("application/json"),
                origin: None,
            },
        )
        .await?,
    );
    requests.push(
        post(
            &client,
            &base,
            "ts_remote_origin",
            &suspension("ts-glm-none"),
            r#"{"toolCallId":"ts-glm-call-1","resumeData":null}"#,
            "application/json",
            Some("http://remote.example"),
        )
        .await?,
    );
    requests.push(
        record(
            &client,
            &base,
            "ts_get",
            Method::GET,
            &suspension("ts-glm-none"),
            None,
            RequestHeaders {
                content_type: None,
                origin: None,
            },
        )
        .await?,
    );
    requests.push(
        record(
            &client,
            &base,
            "ts_put",
            Method::PUT,
            &suspension("ts-glm-none"),
            Some(r#"{"toolCallId":"ts-glm-call-1","resumeData":null}"#),
            RequestHeaders {
                content_type: Some("application/json"),
                origin: None,
            },
        )
        .await?,
    );
    requests.push(
        record(
            &client,
            &base,
            "ts_delete",
            Method::DELETE,
            &suspension("ts-glm-none"),
            None,
            RequestHeaders {
                content_type: None,
                origin: None,
            },
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_double_claim_first",
            &suspension("ts-glm-r3"),
            &json!({"toolCallId":"ts-glm-call-3","resumeData":null}),
        )
        .await?,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_double_claim_second",
            &suspension("ts-glm-r3"),
            &json!({"toolCallId":"ts-glm-call-3","resumeData":null}),
        )
        .await?,
    );

    streams.push(
        capture_stream(
            &client,
            &base,
            "ts_stream_before",
            &format!("{SESSIONS}/ts-glm-r1/stream"),
            6,
            1500,
        )
        .await,
    );
    requests.push(
        post_json(
            &client,
            &base,
            "ts_stream_resume",
            &suspension("ts-glm-r1"),
            &json!({"toolCallId":"ts-glm-call-1","resumeData":{"answer":"stream"}}),
        )
        .await?,
    );
    streams.push(
        capture_stream(
            &client,
            &base,
            "ts_stream_after",
            &format!("{SESSIONS}/ts-glm-r1/stream"),
            8,
            3000,
        )
        .await,
    );

    println!(
        "{}",
        serde_json::to_string(&json!({"base":base,"requests":requests,"streams":streams}))?
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    run().await
}
