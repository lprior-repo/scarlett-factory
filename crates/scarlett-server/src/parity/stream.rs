use std::convert::Infallible;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use futures_util::stream;
use scarlett_router::scrub::Redactor;
use scarlett_runtime::api_runs::{
    FailureReason, FollowEnd, Following, ItemBody, RunStatus, StreamItem, uuid_to_ulid,
};
use serde_json::{Value, json};

pub const EVENT_CONTRACT_VERSION: u32 = 6;
pub const FABRO_KEEP_ALIVE: &str = ": keep-alive\n\n";
pub const FABRO_KEEP_ALIVE_EVERY: Duration = Duration::from_secs(15);
pub const MASTRA_SEPARATOR: u8 = 0x1e;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    FabroSse,
    MastraChunks,
}

fn millis(item: &StreamItem) -> i64 {
    item.recorded_at.timestamp_millis()
}

fn status_json(status: RunStatus) -> Value {
    match status {
        RunStatus::Running => json!({"kind": "running"}),
        RunStatus::Succeeded => json!({"kind": "succeeded", "reason": "completed"}),
        RunStatus::Failed(FailureReason::WorkflowError) => {
            json!({"kind": "failed", "reason": "workflow_error"})
        }
        RunStatus::Failed(FailureReason::Cancelled) => {
            json!({"kind": "failed", "reason": "cancelled"})
        }
        RunStatus::Failed(FailureReason::Terminated) => {
            json!({"kind": "failed", "reason": "terminated"})
        }
    }
}

fn transition(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Running => "running",
        RunStatus::Succeeded => "succeeded",
        RunStatus::Failed(_) => "failed",
    }
}

fn run_text(item: &StreamItem) -> String {
    uuid_to_ulid(item.run).to_string()
}

pub fn fabro_item(item: &StreamItem) -> Value {
    let record = match &item.body {
        ItemBody::Lifecycle { status } => json!({
            "kind": "run.lifecycle",
            "transition": transition(*status),
            "status": status_json(*status),
        }),
        ItemBody::Record {
            execution,
            seq,
            origin,
            body,
        } => json!({
            "kind": "flow.record",
            "execution": execution,
            "seq": seq,
            "origin": origin,
            "body": body,
        }),
    };
    json!({
        "run_id": run_text(item),
        "stream_seq": item.seq,
        "kind": "platform",
        "id": item.seq.to_string(),
        "recorded_at": millis(item),
        "item": {
            "seq": item.seq,
            "recorded_at": millis(item),
            "record": record,
        },
    })
}

fn redacted(text: String, redactor: Option<&Redactor>) -> Option<Bytes> {
    let body = redactor
        .and_then(|redactor| redactor.bytes(text.as_bytes()))
        .unwrap_or_else(|| Bytes::from(text));
    serde_json::from_slice::<Value>(&body).ok()?;
    Some(body)
}

fn frame(body: Bytes, encoding: Encoding) -> Bytes {
    match encoding {
        Encoding::FabroSse => {
            let mut framed = Vec::with_capacity(body.len() + 8);
            framed.extend_from_slice(b"data: ");
            framed.extend_from_slice(&body);
            framed.extend_from_slice(b"\n\n");
            Bytes::from(framed)
        }
        Encoding::MastraChunks => {
            let mut framed = Vec::with_capacity(body.len() + 1);
            framed.extend_from_slice(&body);
            framed.push(MASTRA_SEPARATOR);
            Bytes::from(framed)
        }
    }
}

fn redacted_frame(text: String, encoding: Encoding, redactor: Option<&Redactor>) -> Bytes {
    redacted(text, redactor).map_or_else(
        || redaction_failed_frame(encoding),
        |body| frame(body, encoding),
    )
}

fn item_frame(text: String, encoding: Encoding, redactor: Option<&Redactor>) -> Bytes {
    redacted(text, redactor).map_or_else(
        || {
            error_frame(
                &FollowEnd::Source("redaction produced invalid JSON".to_owned()),
                encoding,
                None,
            )
        },
        |body| frame(body, encoding),
    )
}

pub fn fabro_frame(item: &StreamItem, redactor: Option<&Redactor>) -> Bytes {
    item_frame(fabro_item(item).to_string(), Encoding::FabroSse, redactor)
}

pub fn fabro_page(
    items: &[StreamItem],
    has_more: bool,
    redactor: Option<&Redactor>,
) -> Result<Value, serde_json::Error> {
    let mut data = Vec::with_capacity(items.len());
    for item in items {
        let value = fabro_item(item);
        let changed = match redactor {
            Some(redactor) => redactor.bytes(value.to_string().as_bytes()),
            None => None,
        };
        data.push(match changed {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => value,
        });
    }
    Ok(json!({
        "data": data,
        "meta": {"has_more": has_more},
        "event_contract_version": EVENT_CONTRACT_VERSION,
    }))
}

pub fn mastra_chunk(item: &StreamItem) -> Value {
    let run = run_text(item);
    let index = item.recorded_at.timestamp_millis() * 1000 + item.seq as i64;
    match &item.body {
        ItemBody::Lifecycle { status } => {
            let (kind, payload) = match status {
                RunStatus::Running => ("workflow-start", json!({"workflowId": run})),
                RunStatus::Succeeded => (
                    "workflow-finish",
                    json!({
                        "workflowId": run,
                        "workflowStatus": "success",
                        "output": {"usage": {}},
                        "metadata": {}
                    }),
                ),
                RunStatus::Failed(FailureReason::Cancelled) => ("workflow-canceled", json!({})),
                RunStatus::Failed(reason) => (
                    "workflow-finish",
                    json!({
                        "workflowId": run,
                        "workflowStatus": "failed",
                        "output": {"usage": {}},
                        "metadata": {"error": format!("{:?}", reason), "errorMessage": format!("{:?}", reason)}
                    }),
                ),
            };
            json!({
                "type": kind,
                "runId": run,
                "from": "WORKFLOW",
                "payload": payload,
                "index": index,
            })
        }
        ItemBody::Record {
            execution,
            seq,
            origin,
            body,
        } => json!({
            "type": "workflow-step-output",
            "runId": run,
            "from": "WORKFLOW",
            "payload": {
                "execution": execution,
                "seq": seq,
                "origin": origin,
                "body": body,
                "output": body
            },
            "index": index,
        }),
    }
}

pub fn mastra_frame(item: &StreamItem, redactor: Option<&Redactor>) -> Bytes {
    item_frame(
        mastra_chunk(item).to_string(),
        Encoding::MastraChunks,
        redactor,
    )
}

fn redaction_failed_frame(encoding: Encoding) -> Bytes {
    let body = match encoding {
        Encoding::FabroSse => {
            json!({"error": "redaction failed", "retryable": false}).to_string()
        }
        Encoding::MastraChunks => json!({
            "type": "workflow-finish",
            "from": "WORKFLOW",
            "payload": {
                "workflowStatus": "failed",
                "output": {"usage": {}},
                "metadata": {"error": "redaction failed", "errorMessage": "redaction failed", "retryable": false}
            }
        })
        .to_string(),
    };
    frame(Bytes::from(body), encoding)
}

fn error_frame(error: &FollowEnd, encoding: Encoding, redactor: Option<&Redactor>) -> Bytes {
    let message = match error {
        FollowEnd::Source(message) if !message.starts_with("event source: ") => {
            format!("event source: {message}")
        }
        _ => error.to_string(),
    };
    match encoding {
        Encoding::FabroSse => {
            let body = json!({"error": message, "retryable": error.retryable()}).to_string();
            redacted_frame(body, encoding, redactor)
        }
        Encoding::MastraChunks => {
            let body = json!({
                "type": "workflow-finish",
                "from": "WORKFLOW",
                "payload": {
                    "workflowStatus": "failed",
                    "output": {"usage": {}},
                    "metadata": {
                        "error": message,
                        "errorMessage": message,
                        "retryable": error.retryable()
                    }
                }
            })
            .to_string();
            redacted_frame(body, encoding, redactor)
        }
    }
}

enum Phase {
    Open(Following, Option<Redactor>, Encoding),
    Done,
}

#[cfg(test)]
mod redaction_tests {
    use super::*;
    use scarlett_router::scrub::{MARKER, Policy};

    const SECRET: &str = concat!("test", "-value", "-9384");

    fn redactor() -> Redactor {
        Redactor::new(
            Policy::Secrets,
            [("SCARLETT_TEST_SECRET".to_owned(), SECRET.to_owned())],
        )
        .unwrap()
    }

    fn fabro_json(frame: &[u8]) -> Value {
        let text = std::str::from_utf8(frame).unwrap();
        serde_json::from_str(text.strip_prefix("data: ").unwrap().trim_end()).unwrap()
    }

    fn mastra_json(frame: &[u8]) -> Value {
        assert_eq!(frame.last(), Some(&MASTRA_SEPARATOR));
        serde_json::from_slice(&frame[..frame.len() - 1]).unwrap()
    }

    #[test]
    fn malformed_json_fails_closed_with_exact_fallback_frames() {
        assert_eq!(
            fabro_json(&item_frame(
                "{".to_owned(),
                Encoding::FabroSse,
                Some(&redactor())
            )),
            json!({
                "error": "event source: redaction produced invalid JSON",
                "retryable": true
            })
        );
        assert_eq!(
            mastra_json(&item_frame(
                "{".to_owned(),
                Encoding::MastraChunks,
                Some(&redactor())
            )),
            json!({
                "type": "workflow-finish",
                "from": "WORKFLOW",
                "payload": {
                    "workflowStatus": "failed",
                    "output": {"usage": {}},
                    "metadata": {
                        "error": "event source: redaction produced invalid JSON",
                        "errorMessage": "event source: redaction produced invalid JSON",
                        "retryable": true
                    }
                }
            })
        );
    }

    #[test]
    fn malformed_error_text_is_not_emitted_and_json_error_is_exact() {
        assert_eq!(
            fabro_json(&redacted_frame(
                "{".to_owned(),
                Encoding::FabroSse,
                Some(&redactor())
            )),
            json!({"error": "redaction failed", "retryable": false})
        );
        let error = FollowEnd::Source(format!("upstream rejected {SECRET}"));
        let redactor = redactor();
        assert_eq!(
            fabro_json(&redacted_frame(
                error.to_string(),
                Encoding::FabroSse,
                Some(&redactor)
            )),
            json!({"error": "redaction failed", "retryable": false})
        );
        let frame = error_frame(&error, Encoding::FabroSse, Some(&redactor));
        assert_eq!(
            fabro_json(&frame),
            json!({
                "error": format!("event source: upstream rejected {MARKER}"),
                "retryable": true
            })
        );
    }
}

pub fn follow_response(
    following: Following,
    encoding: Encoding,
    redactor: Option<Redactor>,
) -> Response {
    let frames = stream::unfold(
        Phase::Open(following, redactor, encoding),
        |phase| async move {
            match phase {
                Phase::Done => None,
                Phase::Open(mut following, redactor, encoding) => loop {
                    let keep_alive = tokio::time::sleep(FABRO_KEEP_ALIVE_EVERY);
                    tokio::select! {
                        next = following.next() => match next {
                            Ok(Some(item)) => {
                                let frame = match encoding {
                                    Encoding::FabroSse => fabro_frame(&item, redactor.as_ref()),
                                    Encoding::MastraChunks => mastra_frame(&item, redactor.as_ref()),
                                };
                                return Some((Ok::<_, Infallible>(frame), Phase::Open(following, redactor, encoding)));
                            }
                            Ok(None) => return None,
                            Err(error) => {
                                let frame = error_frame(&error, encoding, redactor.as_ref());
                                return Some((Ok::<_, Infallible>(frame), Phase::Done));
                            }
                        },
                        () = keep_alive, if encoding == Encoding::FabroSse => {
                            return Some((
                                Ok(Bytes::from_static(FABRO_KEEP_ALIVE.as_bytes())),
                                Phase::Open(following, redactor, encoding),
                            ));
                        }
                    }
                },
            }
        },
    );
    let mut response = Response::new(Body::from_stream(frames));
    let headers = response.headers_mut();
    match encoding {
        Encoding::FabroSse => {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        }
        Encoding::MastraChunks => {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        }
    }
    response
}
