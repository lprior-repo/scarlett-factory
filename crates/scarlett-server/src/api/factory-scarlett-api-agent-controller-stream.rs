use std::{
    convert::Infallible, future,
    sync::{Arc, LazyLock},
    time::Instant,
};

use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use futures_util::stream;
use scarlett_runtime::stream::session_sse::{
    EventFrames, SessionSseFanout, SessionSseSubscription, SseFrame, SseMessage, SseView,
};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{ProjectReads, Registry, controller_not_found, native_json, session_not_started};
use crate::units::{add_cors, hono_decode_component, hono_query_pairs};

#[path = "factory-scarlett-api-agent-controller-display.rs"]
mod display;

pub(super) use display::Snapshot;

#[derive(Clone)]
pub(super) struct PendingApproval {
    thread_id: Option<String>,
    tool_call_id: String,
    frame: SseFrame,
}

type Bootstrap = (Arc<Snapshot>, Option<PendingApproval>);

pub(super) enum Update {
    Rebind(Arc<Snapshot>),
    Approval(Option<PendingApproval>),
    ApprovalCleared(Option<String>, String),
    Other,
}

pub(super) type Events = SessionSseFanout<
    Update,
    Bootstrap,
    fn(&mut Bootstrap, &Update),
    fn(&Bootstrap, SseView) -> Vec<SseMessage>,
>;

pub(super) fn events(snapshot: Snapshot) -> Arc<Events> {
    Arc::new(Events::new(
        (Arc::new(snapshot), None),
        |current, next| match next {
            Update::Rebind(snapshot) => *current = (snapshot.clone(), None),
            Update::Approval(approval) => current.1.clone_from(approval),
            Update::ApprovalCleared(thread_id, tool_call_id) => {
                if current.1.as_ref().is_some_and(|approval| {
                    approval.tool_call_id == *tool_call_id
                        && (thread_id.is_none() || approval.thread_id == *thread_id)
                })
                {
                    current.1 = None;
                }
            }
            Update::Other => {}
        },
        |(snapshot, approval), view| {
            let mut messages = snapshot.bootstrap(view);
            messages.extend(
                approval
                    .as_ref()
                    .map(|approval| SseMessage::raw(approval.frame.clone())),
            );
            messages
        },
    ))
}

pub(super) fn rebind(events: &Events, snapshot: Snapshot) {
    let frames = EventFrames::with_views(snapshot.full(), None);
    if let Err(error) = events.publish(&Update::Rebind(Arc::new(snapshot)), &frames, Instant::now())
    {
        tracing::debug!(%error, "controller stream thread rebind not delivered");
    }
}

pub(super) fn publish_model_events<const N: usize>(events: &Events, raw: [Value; N]) {
    let mut update = Update::Other;
    let raw = raw.map(|event| {
        let frame = SseFrame::new(format!("data: {event}\n\n"));
        match (event["type"].as_str(), event["toolCallId"].as_str()) {
            (Some("tool_approval_required"), Some(id)) => {
                update = Update::Approval(Some(PendingApproval {
                    thread_id: event["threadId"].as_str().map(str::to_owned),
                    tool_call_id: id.to_owned(),
                    frame: frame.clone(),
                }));
            }
            (Some("tool_end"), Some(id)) => {
                update = Update::ApprovalCleared(
                    event["threadId"].as_str().map(str::to_owned), id.to_owned(),
                );
            }
            (Some("agent_end" | "error"), _) => update = Update::Approval(None),
            _ => {}
        }
        EventFrames::shared(frame)
    });
    if let Err(error) = events.publish_with(
        &update,
        |(snapshot, _)| {
            raw.into_iter()
                .flat_map(|event| [event, EventFrames::with_views(snapshot.full(), None)])
                .collect::<Vec<_>>()
        },
        Instant::now(),
    ) {
        tracing::debug!(%error, "controller model events not delivered");
    }
}

pub(super) fn clear_approval(events: &Events, thread_id: &str, tool_call_id: &str) {
    let event = json!({
        "type": "tool_approval_resolved",
        "threadId": thread_id,
        "toolCallId": tool_call_id,
    });
    let frames = EventFrames::shared(SseFrame::new(format!("data: {event}\n\n")));
    if let Err(error) = events.publish(
        &Update::ApprovalCleared(Some(thread_id.to_owned()), tool_call_id.to_owned()),
        &frames,
        Instant::now(),
    ) {
        tracing::debug!(%error, "controller approval clear not delivered");
    }
}

fn options(request: &Request) -> Result<(SseView, bool), &'static str> {
    let pairs = hono_query_pairs(request);
    let report_instance = pairs.iter()
        .any(|(key, value)| key == "approvalInstance" && value == "true");
    let mut values = pairs.iter().filter(|(key, _)| key == "displayState");
    let Some((_, value)) = values.next() else {
        return Ok((SseView::Full, report_instance));
    };
    if values.next().is_some() {
        return Err("array");
    }
    match value.as_ref() {
        "true" => Ok((SseView::Full, report_instance)),
        "false" => Ok((SseView::Lean, report_instance)),
        _ => Err("string"),
    }
}

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    static APPROVAL_INSTANCE: LazyLock<SseFrame> = LazyLock::new(|| {
        let id = uuid::Uuid::new_v4();
        SseFrame::new(format!("event: approval-instance\ndata: \"{id}\"\n\n"))
    });
    let options = options(&request);
    let (parts, _) = request.into_parts();
    let headers = &parts.headers;
    let (view, report_approval_instance) = match options {
        Ok(options) => options,
        Err(kind) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{
                    "field":"displayState",
                    "message":format!("Invalid input: expected boolean, received {kind}")
                }]}),
                headers,
            );
        }
    };
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let shutdown = registry.shutdown_receiver();
    if *shutdown.borrow() {
        return unavailable(headers);
    }
    let events = match registry.open_stream(storage, &session_id).await {
        Ok(Some(events)) => events,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => return error.stream_response(headers),
    };
    let tail = report_approval_instance.then(|| SseMessage::raw(APPROVAL_INSTANCE.clone()));
    match events.subscribe_with_tail(view, Instant::now(), tail) {
        Ok(subscription) => response(events, subscription, shutdown, headers),
        Err(error) => {
            tracing::debug!(%error, "controller SSE subscription refused");
            unavailable(headers)
        }
    }
}

fn unavailable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error":"Controller stream is unavailable"}),
        headers,
    )
}

fn response(
    events: Arc<Events>,
    subscription: SessionSseSubscription,
    shutdown: watch::Receiver<bool>,
    request_headers: &HeaderMap,
) -> Response {
    let stream = stream::unfold(
        StreamBody {
            events,
            subscription,
            shutdown: Some(shutdown),
        },
        |mut body| async move {
            let frame = body.next_frame().await?;
            Some((
                Ok::<_, Infallible>(Bytes::from_owner(WireFrame(frame))),
                body,
            ))
        },
    );
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    add_cors(request_headers, headers);
    response
}

struct WireFrame(SseFrame);

impl AsRef<[u8]> for WireFrame {
    fn as_ref(&self) -> &[u8] {
        self.0.as_str().as_bytes()
    }
}

struct StreamBody {
    events: Arc<Events>,
    subscription: SessionSseSubscription,
    shutdown: Option<watch::Receiver<bool>>,
}

impl StreamBody {
    async fn next_frame(&mut self) -> Option<SseFrame> {
        loop {
            let deadline = self.subscription.next_deadline();
            tokio::select! {
                biased;
                () = wait_for_shutdown(self.shutdown.as_mut()) => {
                    self.events.shutdown(Instant::now());
                    self.shutdown = None;
                }
                frame = future::poll_fn(|cx| self.subscription.poll_frame(Instant::now(), cx)) => {
                    return frame;
                }
                () = wait_for_deadline(deadline) => {}
            }
        }
    }
}

async fn wait_for_shutdown(shutdown: Option<&mut watch::Receiver<bool>>) {
    match shutdown {
        Some(shutdown) => drop(shutdown.wait_for(|stopped| *stopped).await),
        None => future::pending().await,
    }
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    fn replay(events: &Events) -> Vec<Value> {
        let mut subscription = events.subscribe(SseView::Full, Instant::now()).unwrap();
        let mut context = Context::from_waker(Waker::noop());
        let mut approvals = Vec::new();
        while let Poll::Ready(Some(frame)) = subscription.poll_frame(Instant::now(), &mut context) {
            if let Some(data) = frame.as_str().strip_prefix("data: ") {
                let event: Value = serde_json::from_str(data).unwrap();
                if event["type"] == "tool_approval_required" {
                    approvals.push(event);
                }
            }
        }
        approvals
    }

    #[test]
    fn reconnect_only_replays_unanswered_calls() {
        let events = events(Snapshot::new(None));
        let request = |id| json!({"type":"tool_approval_required","threadId":"thread","toolCallId":id});
        publish_model_events(&events, [request("a")]);
        assert_eq!(replay(&events), [request("a")]);
        clear_approval(&events, "old-thread", "a");
        assert_eq!(replay(&events), [request("a")]);
        clear_approval(&events, "thread", "a");
        assert!(replay(&events).is_empty());
        publish_model_events(&events, [request("b")]);
        clear_approval(&events, "thread", "a");
        publish_model_events(&events, [json!({"type":"tool_end","toolCallId":"a"})]);
        assert_eq!(replay(&events), [request("b")]);
        publish_model_events(&events, [json!({"type":"tool_end","toolCallId":"b"})]);
        assert!(replay(&events).is_empty());
    }
}
