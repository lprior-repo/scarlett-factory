use std::{
    convert::Infallible,
    future,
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
use crate::units::{
    add_cors, factory_session_reads::ProjectScope, hono_decode_component, hono_query_pairs,
};

#[path = "factory-scarlett-api-agent-controller-display.rs"]
mod display;

pub(super) use display::Snapshot;

#[derive(Clone)]
pub(super) struct PendingApproval {
    thread_id: Option<String>,
    tool_call_id: String,
    frame: SseFrame,
}

type Bootstrap = (Arc<Snapshot>, Option<PendingApproval>, Option<LiveTurn>);

pub(super) struct LiveTurn {
    id: Arc<str>,
    messages: Vec<LiveMessage>,
    running: bool,
}

enum LiveMessage {
    User(Value),
    Assistant { id: String, text: String },
}

impl LiveTurn {
    fn apply(&mut self, event: &Value) {
        let message = &event["message"];
        match event["type"].as_str() {
            Some("agent_start") => self.running = true,
            Some("agent_end") => {
                self.running = false;
                self.messages.clear();
            }
            Some("message_start") if message["role"] == "assistant" => {
                if let Some(id) = message["id"].as_str() {
                    let text = message["content"]["parts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|part| part["type"] == "text")
                        .filter_map(|part| part["text"].as_str())
                        .collect::<String>();
                    self.messages.push(LiveMessage::Assistant {
                        id: id.to_owned(),
                        text,
                    });
                }
            }
            Some("message_start")
                if message["role"] == "signal"
                    && message["content"]["metadata"]["signal"]["type"] == "user" =>
            {
                self.messages.push(LiveMessage::User(event.clone()));
            }
            Some("message_update") if event["event"]["type"] == "text-delta" => {
                if let Some(target) = event["id"].as_str()
                    && let Some(delta) = event["event"]["delta"].as_str()
                    && let Some(text) =
                        self.messages
                            .iter_mut()
                            .rev()
                            .find_map(|message| match message {
                                LiveMessage::Assistant { id, text } if id == target => Some(text),
                                _ => None,
                            })
                {
                    text.push_str(delta);
                }
            }
            _ => {}
        }
    }

    fn bootstrap<'a>(&'a self, thread: &'a str) -> impl Iterator<Item = SseMessage> + 'a {
        std::iter::once(json!({"type":"agent_start","threadId":thread}))
            .chain(self.messages.iter().map(move |message| match message {
                LiveMessage::User(event) => event.clone(),
                LiveMessage::Assistant { id, text } => {
                    json!({"type":"message_start","message":{"id":id,"role":"assistant",
                        "threadId":thread,"content":{"parts":[{"type":"text","text":text}]}}})
                }
            }))
            .map(|event| SseMessage::raw(SseFrame::new(format!("data: {event}\n\n"))))
    }
}

pub(super) enum Update {
    Rebind(Arc<Snapshot>),
    Refresh(Arc<Snapshot>),
    ApprovalCleared(Option<String>, String),
    WaitAborted(String),
    ModelEvents(Vec<Value>),
    Start(TurnScope),
    Turn(TurnScope, Value),
    End(Arc<str>),
    ScopedNotice,
}

pub(super) type Events = SessionSseFanout<
    Update,
    Bootstrap,
    fn(&mut Bootstrap, &Update),
    fn(&Bootstrap, SseView) -> Vec<SseMessage>,
>;

#[cfg(test)]
pub(super) fn events(snapshot: Snapshot) -> Arc<Events> {
    restored_events(snapshot, None, "")
}

pub(super) fn restored_events(
    snapshot: Snapshot,
    wait: Option<super::pending::Wait>,
    owner: &str,
) -> Arc<Events> {
    let mut approval = None;
    let mut live = None;
    if let Some(wait) = wait {
        if wait.phase == "interrupted"
            || wait.owner_id != owner && (wait.dispatched || wait.phase == "executing")
        {
            let event = json!({"type":"error","threadId":wait.thread_id,"error":{
                "name":"ControllerTurnInterrupted","message":"The previous controller turn was interrupted and cannot be resumed."}});
            approval = Some(PendingApproval {
                thread_id: Some(wait.thread_id),
                tool_call_id: wait.call_id,
                frame: SseFrame::new(format!("data: {event}\n\n")),
            });
        } else if wait.phase == "waiting" || (wait.phase == "answered" && wait.owner_id != owner) {
            apply_approval(&mut approval, &wait.event());
            live = Some(LiveTurn {
                id: Arc::from(wait.run_id),
                messages: Vec::new(),
                running: true,
            });
        }
    }
    Arc::new(Events::new(
        (Arc::new(snapshot), approval, live),
        |current, next| match next {
            Update::Rebind(snapshot) => {
                if current.0.binding != snapshot.binding {
                    current.1 = None;
                    current.2 = None;
                }
                current.0 = snapshot.clone();
            }
            Update::Refresh(snapshot) if current.0.binding == snapshot.binding => {
                current.0 = snapshot.clone();
            }
            Update::Refresh(_) => {}
            Update::Start(scope) if scope.matches(&current.0) => {
                current.1 = None;
                current.2 = Some(LiveTurn {
                    id: scope.id.clone(),
                    messages: Vec::new(),
                    running: false,
                });
            }
            Update::Turn(scope, event) if scope.active(current) => {
                if let Some(turn) = &mut current.2 {
                    turn.apply(event);
                }
                apply_approval(&mut current.1, event);
            }
            Update::End(run)
                if current
                    .2
                    .as_ref()
                    .is_some_and(|turn| Arc::ptr_eq(&turn.id, run)) =>
            {
                current.1 = None;
                current.2 = None;
            }
            Update::Start(_) | Update::Turn(_, _) | Update::End(_) | Update::ScopedNotice => {}
            Update::ApprovalCleared(thread_id, tool_call_id) => {
                if current.1.as_ref().is_some_and(|approval| {
                    approval.tool_call_id == *tool_call_id
                        && (thread_id.is_none() || approval.thread_id == *thread_id)
                }) {
                    current.1 = None;
                }
            }
            Update::WaitAborted(thread) => {
                if current
                    .0
                    .binding
                    .as_ref()
                    .is_some_and(|(_, bound)| bound == thread)
                {
                    current.1 = None;
                    current.2 = None;
                }
            }
            Update::ModelEvents(events) => {
                for event in events {
                    apply_approval(&mut current.1, event);
                }
            }
        },
        |(snapshot, approval, live), view| {
            let mut messages = snapshot.bootstrap(view);
            if let (Some((_, thread)), Some(turn)) = (&snapshot.binding, live)
                && turn.running
            {
                messages.extend(turn.bootstrap(thread));
            }
            messages.extend(
                approval
                    .as_ref()
                    .map(|approval| SseMessage::raw(approval.frame.clone())),
            );
            messages
        },
    ))
}

fn apply_approval(current: &mut Option<PendingApproval>, event: &Value) {
    match (event["type"].as_str(), event["toolCallId"].as_str()) {
        (Some("tool_approval_required" | "tool_suspended"), Some(id)) => {
            *current = Some(PendingApproval {
                thread_id: event["threadId"].as_str().map(str::to_owned),
                tool_call_id: id.to_owned(),
                frame: SseFrame::new(format!("data: {event}\n\n")),
            });
        }
        (Some("tool_end"), Some(id))
            if current.as_ref().is_some_and(|approval| {
                approval.tool_call_id == id
                    && event["threadId"]
                        .as_str()
                        .is_none_or(|thread| approval.thread_id.as_deref() == Some(thread))
            }) =>
        {
            *current = None
        }
        (Some("agent_end" | "error"), _)
            if current.as_ref().is_some_and(|approval| {
                event["threadId"]
                    .as_str()
                    .is_none_or(|thread| approval.thread_id.as_deref() == Some(thread))
            }) =>
        {
            *current = None
        }
        _ => {}
    }
}

#[derive(Clone)]
pub(super) struct TurnScope {
    id: Arc<str>,
    resource: Arc<str>,
    thread: Arc<str>,
}

impl TurnScope {
    fn matches(&self, snapshot: &Snapshot) -> bool {
        matches_binding(snapshot, &self.resource, &self.thread)
    }

    fn active(&self, state: &Bootstrap) -> bool {
        self.matches(&state.0)
            && state
                .2
                .as_ref()
                .is_some_and(|turn| Arc::ptr_eq(&turn.id, &self.id))
    }
}

pub(super) struct RunEvents {
    events: Arc<Events>,
    scope: TurnScope,
    tap: std::sync::Mutex<Option<TapSender>>,
}

pub(super) type TapSender = tokio::sync::mpsc::Sender<Value>;

impl RunEvents {
    pub(super) fn new(events: Arc<Events>, resource: &str, thread: &str, run: &str) -> Self {
        Self::new_with_tap(events, resource, thread, run, None)
    }

    pub(super) fn new_with_tap(
        events: Arc<Events>,
        resource: &str,
        thread: &str,
        run: &str,
        tap: Option<TapSender>,
    ) -> Self {
        let scope = TurnScope {
            id: run.into(),
            resource: resource.into(),
            thread: thread.into(),
        };
        let _ = events.publish_with(&Update::Start(scope.clone()), |_| [], Instant::now());
        Self {
            events,
            scope,
            tap: std::sync::Mutex::new(tap),
        }
    }

    pub(super) fn publish(&self, event: Value) {
        if [&event["threadId"], &event["message"]["threadId"]]
            .into_iter()
            .filter_map(Value::as_str)
            .any(|thread| thread != self.scope.thread.as_ref())
        {
            return;
        }
        if let Ok(tap) = self.tap.lock()
            && let Some(tap) = tap.as_ref()
        {
            let _ = tap.try_send(Value::Null);
        }
        let update = Update::Turn(self.scope.clone(), event);
        let Update::Turn(_, event) = &update else {
            unreachable!()
        };
        let _ = self.events.publish_with(
            &update,
            |state| {
                if self.scope.active(state) {
                    vec![
                        EventFrames::shared(SseFrame::new(format!("data: {event}\n\n"))),
                        EventFrames::with_views(state.0.full(), None),
                    ]
                } else {
                    Vec::new()
                }
            },
            Instant::now(),
        );
    }

    pub(super) fn finish(&self) {
        let _ =
            self.events
                .publish_with(&Update::End(self.scope.id.clone()), |_| [], Instant::now());
    }

    pub(super) fn refresh(&self, snapshot: Snapshot) {
        let update = Update::Refresh(Arc::new(snapshot));
        let _ = self.events.publish_with(
            &update,
            |state| {
                self.scope
                    .matches(&state.0)
                    .then(|| EventFrames::with_views(state.0.full(), None))
                    .into_iter()
                    .collect::<Vec<_>>()
            },
            Instant::now(),
        );
    }

    pub(super) fn committed(&self, event: Value) {
        publish_notice(
            &self.events,
            &self.scope.resource,
            &self.scope.thread,
            event,
        );
    }
}

fn matches_binding(snapshot: &Snapshot, resource: &str, thread: &str) -> bool {
    snapshot
        .binding
        .as_ref()
        .is_some_and(|(bound_resource, bound_thread)| {
            bound_resource == resource && bound_thread == thread
        })
}

pub(super) fn publish_notice(events: &Events, resource: &str, thread: &str, event: Value) {
    let _ = events.publish_with(
        &Update::ScopedNotice,
        |state| {
            matches_binding(&state.0, resource, thread)
                .then(|| EventFrames::shared(SseFrame::new(format!("data: {event}\n\n"))))
                .into_iter()
                .collect::<Vec<_>>()
        },
        Instant::now(),
    );
}

impl Drop for RunEvents {
    fn drop(&mut self) {
        self.finish();
    }
}

pub(super) fn clear_binding(events: &Events) {
    let _ = events.publish_with(
        &Update::Rebind(Arc::new(Snapshot::new(None))),
        |_| [],
        Instant::now(),
    );
}

pub(super) fn revoke(events: &Events) {
    clear_binding(events);
    events.shutdown(Instant::now());
}

pub(super) fn rebind(events: &Events, snapshot: Snapshot) {
    let frames = EventFrames::with_views(snapshot.full(), None);
    if let Err(error) = events.publish(&Update::Rebind(Arc::new(snapshot)), &frames, Instant::now())
    {
        tracing::debug!(%error, "controller stream thread rebind not delivered");
    }
}

pub(super) fn publish_model_events<const N: usize>(events: &Events, raw: [Value; N]) {
    let frames = raw
        .each_ref()
        .map(|event| EventFrames::shared(SseFrame::new(format!("data: {event}\n\n"))));
    if let Err(error) = events.publish_with(
        &Update::ModelEvents(Vec::from(raw)),
        |(snapshot, _, _)| {
            frames
                .into_iter()
                .flat_map(|event| [event, EventFrames::with_views(snapshot.full(), None)])
                .collect::<Vec<_>>()
        },
        Instant::now(),
    ) {
        tracing::debug!(%error, "controller model events not delivered");
    }
}

pub(super) fn clear_wait(events: &Events, thread: &str) {
    let event = json!({"type":"agent_end","reason":"aborted","threadId":thread});
    let _ = events.publish_with(
        &Update::WaitAborted(thread.to_owned()),
        |state| {
            state
                .1
                .as_ref()
                .is_some_and(|approval| approval.thread_id.as_deref() == Some(thread))
                .then(|| EventFrames::shared(SseFrame::new(format!("data: {event}\n\n"))))
                .into_iter()
                .collect::<Vec<_>>()
        },
        Instant::now(),
    );
}

pub(super) fn clear_approval(events: &Events, thread_id: &str, tool_call_id: &str) {
    let event = json!({
        "type": "tool_approval_resolved",
        "threadId": thread_id,
        "toolCallId": tool_call_id,
    });
    let frames = EventFrames::shared(SseFrame::new(format!("data: {event}\n\n")));
    if let Err(error) = events.publish_with(
        &Update::ApprovalCleared(Some(thread_id.to_owned()), tool_call_id.to_owned()),
        |state| {
            state
                .0
                .binding
                .as_ref()
                .is_none_or(|(_, bound)| bound == thread_id)
                .then_some(frames)
                .into_iter()
                .collect::<Vec<_>>()
        },
        Instant::now(),
    ) {
        tracing::debug!(%error, "controller approval clear not delivered");
    }
}

fn options(request: &Request) -> Result<(SseView, bool), &'static str> {
    let pairs = hono_query_pairs(request);
    let report_instance = pairs
        .iter()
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
    scope: Option<&ProjectScope>,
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
    let events = match registry.open_stream_in(storage, &session_id, scope).await {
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
    fn replay_and_live_publication_follow_the_bound_resource_and_thread() {
        fn snapshot(resource: &str, thread: &str) -> Snapshot {
            let mut snapshot = Snapshot::new(None);
            snapshot.binding = Some((resource.to_owned(), thread.to_owned()));
            snapshot
        }

        fn drain(sub: &mut SessionSseSubscription) -> Vec<Value> {
            let mut cx = Context::from_waker(Waker::noop());
            let mut frames = Vec::new();
            while let Poll::Ready(Some(frame)) = sub.poll_frame(Instant::now(), &mut cx) {
                if let Some(data) = frame.as_str().strip_prefix("data: ") {
                    frames.push(serde_json::from_str::<Value>(data).unwrap());
                }
            }
            frames
        }

        let events = events(snapshot("resource-a", "a"));
        let reconnect = || drain(&mut events.subscribe(SseView::Lean, Instant::now()).unwrap());
        let start = |run: &RunEvents, thread, id| {
            run.publish(json!({"type":"agent_start","threadId":thread}));
            run.publish(
                json!({"type":"message_start","message":{"id":id,"threadId":thread,
                "role":"assistant","content":{"parts":[]}}}),
            );
        };
        let delta = |run: &RunEvents, thread, id, text| {
            run.publish(json!({"type":"message_update","threadId":thread,"id":id,
                "event":{"type":"text-delta","delta":text}}));
        };
        let user = json!({"type":"message_start","message":{"id":"user-1","role":"signal",
            "content":{"metadata":{"signal":{"type":"user","contents":"Fix it"}}}}});
        let steered = RunEvents::new(events.clone(), "resource-a", "a", "zero");
        steered.publish(json!({"type":"agent_start","threadId":"a"}));
        steered.publish(user.clone());
        assert_eq!(reconnect()[1], user);
        drop(steered);
        let first = RunEvents::new(events.clone(), "resource-a", "a", "one");
        start(&first, "a", "first");
        delta(&first, "a", "first", "hello ");
        delta(&first, "b", "first", "wrong thread");
        delta(&first, "a", "first", "world");
        let frames = reconnect();
        assert_eq!(frames[0], json!({"type":"agent_start","threadId":"a"}));
        assert_eq!(
            frames[1]["message"]["content"]["parts"][0]["text"],
            "hello world"
        );

        rebind(&events, snapshot("resource-a", "b"));
        let mut viewer = events.subscribe(SseView::Lean, Instant::now()).unwrap();
        delta(&first, "a", "first", "wrong thread");
        assert!(drain(&mut viewer).is_empty());
        assert!(reconnect().is_empty());

        rebind(&events, snapshot("resource-b", "a"));
        delta(&first, "a", "first", "wrong resource");
        publish_notice(
            &events,
            "resource-a",
            "a",
            json!({"type":"error","error":"wrong resource"}),
        );
        assert!(drain(&mut viewer).is_empty());
        assert!(reconnect().is_empty());

        let second = RunEvents::new(events.clone(), "resource-b", "a", "two");
        start(&second, "a", "second");
        delta(&second, "a", "second", "new text");
        drop(first);
        assert_eq!(
            reconnect()[1]["message"]["content"]["parts"][0]["text"],
            "new text"
        );
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _second = second;
                panic!("simulated turn panic");
            }))
            .is_err()
        );
        assert!(reconnect().is_empty());
    }

    #[test]
    fn reconnect_only_replays_unanswered_calls() {
        let events = events(Snapshot::new(None));
        let request =
            |id| json!({"type":"tool_approval_required","threadId":"thread","toolCallId":id});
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
