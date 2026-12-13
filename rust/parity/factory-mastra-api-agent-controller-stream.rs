use std::{convert::Infallible, future, sync::Arc, time::Instant};

use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use factory_stream::session_sse::{
    EventFrames, SessionSseFanout, SessionSseSubscription, SseFrame, SseMessage, SseView,
};
use futures_util::stream;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{ProjectReads, Registry, controller_not_found, native_json, session_not_started};
use crate::units::{add_cors, hono_decode_component, hono_query_pairs};

#[path = "factory-mastra-api-agent-controller-display.rs"]
mod display;

pub(super) use display::Snapshot;

type Bootstrap = (Arc<Snapshot>, Option<SseFrame>);

pub(super) enum Update {
    Rebind(Arc<Snapshot>),
    Approval(Option<SseFrame>),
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
            Update::Approval(frame) => current.1.clone_from(frame),
            Update::Other => {}
        },
        |(snapshot, approval), view| {
            let mut messages = snapshot.bootstrap(view);
            messages.extend(approval.clone().map(SseMessage::raw));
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
        match event["type"].as_str() {
            Some("tool_approval_required") => update = Update::Approval(Some(frame.clone())),
            Some("tool_end" | "agent_end" | "error") => update = Update::Approval(None),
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

fn view(request: &Request) -> Result<SseView, &'static str> {
    let pairs = hono_query_pairs(request);
    let mut values = pairs.iter().filter(|(key, _)| key == "displayState");
    let Some((_, value)) = values.next() else {
        return Ok(SseView::Full);
    };
    if values.next().is_some() {
        return Err("array");
    }
    match value.as_ref() {
        "true" => Ok(SseView::Full),
        "false" => Ok(SseView::Lean),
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
    let view = view(&request);
    let (parts, _) = request.into_parts();
    let headers = &parts.headers;
    let view = match view {
        Ok(view) => view,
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
    match events.subscribe(view, Instant::now()) {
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
