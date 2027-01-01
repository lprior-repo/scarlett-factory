use std::convert::Infallible;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use futures_util::stream;
use scarlett_router::scrub::Redactor;
use scarlett_runtime::api_runs::{
    uuid_to_ulid, FailureReason, FollowEnd, Following, ItemBody, RunStatus, StreamItem,
};
use serde_json::{json, Value};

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
    match redactor {
        Some(redactor) => match redactor.bytes(text.as_bytes()) {
            Some(changed) => {
                if serde_json::from_slice::<Value>(&changed).is_err() {
                    None
                } else {
                    Some(changed)
                }
            }
            None => Some(Bytes::from(text)),
        },
        None => Some(Bytes::from(text)),
    }
}

pub fn fabro_frame(item: &StreamItem, redactor: Option<&Redactor>) -> Bytes {
    let body = match redacted(fabro_item(item).to_string(), redactor) {
        Some(body) => body,
        None => {
            return error_frame(
                &FollowEnd::Source("redaction produced invalid JSON".to_owned()),
                Encoding::FabroSse,
                None,
            );
        }
    };
    let mut frame = Vec::with_capacity(body.len() + 8);
    frame.extend_from_slice(b"data: ");
    frame.extend_from_slice(&body);
    frame.extend_from_slice(b"\n\n");
    Bytes::from(frame)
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
    let chunk = mastra_chunk(item);
    match redacted(chunk.to_string(), redactor) {
        Some(body) => {
            let mut frame = Vec::with_capacity(body.len() + 1);
            frame.extend_from_slice(&body);
            frame.push(MASTRA_SEPARATOR);
            Bytes::from(frame)
        }
        None => error_frame(
            &FollowEnd::Source("redaction produced invalid JSON".to_owned()),
            Encoding::MastraChunks,
            None,
        ),
    }
}

fn error_frame(error: &FollowEnd, encoding: Encoding, redactor: Option<&Redactor>) -> Bytes {
    match encoding {
        Encoding::FabroSse => {
            let body =
                json!({"error": error.to_string(), "retryable": error.retryable()}).to_string();
            let body = match redacted(body, redactor) {
                Some(body) => body,
                None => Bytes::from(
                    json!({"error": "redaction failed", "retryable": false}).to_string(),
                ),
            };
            let mut frame = Vec::with_capacity(body.len() + 8);
            frame.extend_from_slice(b"data: ");
            frame.extend_from_slice(&body);
            frame.extend_from_slice(b"\n\n");
            Bytes::from(frame)
        }
        Encoding::MastraChunks => {
            let message = error.to_string();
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
            let body = match redacted(body, redactor) {
                Some(body) => body,
                None => Bytes::from(
                    json!({
                        "type": "workflow-finish",
                        "from": "WORKFLOW",
                        "payload": {
                            "workflowStatus": "failed",
                            "output": {"usage": {}},
                            "metadata": {"error": "redaction failed", "errorMessage": "redaction failed", "retryable": false}
                        }
                    })
                    .to_string(),
                ),
            };
            let mut frame = Vec::with_capacity(body.len() + 1);
            frame.extend_from_slice(&body);
            frame.push(MASTRA_SEPARATOR);
            Bytes::from(frame)
        }
    }
}

enum Phase {
    Open(Following, Option<Redactor>, Encoding),
    Done,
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
