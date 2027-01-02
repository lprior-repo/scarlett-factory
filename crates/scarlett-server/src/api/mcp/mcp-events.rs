use super::super::contract::principal::CredentialStore;
use super::project::{McpProject, Scope};
use super::protocol::RpcError;
use super::{Arc, HeaderMap, HeaderValue, Response, StatusCode, Value, header, json};
use crate::units::add_cors;
use axum::body::Body;
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use futures_util::stream::{self, Stream, StreamExt};
use jiff::Timestamp;
use scarlett_runtime::js_date::to_iso_string;
use scarlett_runtime::pg::mcp_server::{last_event_id, read_events};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, sleep, sleep_until};
use uuid::Uuid;

const RING_CAPACITY: usize = 1000;
const REPLAY_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_STREAMS: usize = 1024;
const DEFAULT_MAX_EVENTS: usize = 100;
pub(super) const MAX_EVENTS: u64 = 1000;
const REAUTH_INTERVAL: Duration = Duration::from_secs(15);
const STREAM_BATCH: usize = 200;
const TABLE_INTERVAL: Duration = Duration::from_secs(1);
const HEARTBEAT: Duration = Duration::from_secs(30);
const CUSTOM: &str = "scarlett.custom";
const PROJECT_ARGUMENT: &str = "factory_project_id";

struct Kind {
    name: &'static str,
    description: &'static str,
    delivery: &'static [&'static str],
    emittable: bool,
    rows: Option<&'static [&'static str]>,
}

const KINDS: [Kind; 5] = [
    Kind {
        name: "scarlett.stage_enter",
        description: "A card entered a board stage.",
        delivery: &["poll", "push"],
        emittable: false,
        rows: Some(&["stage_enter"]),
    },
    Kind {
        name: "scarlett.stage_exit",
        description: "A card left a board stage.",
        delivery: &["poll", "push"],
        emittable: false,
        rows: Some(&["stage_exit"]),
    },
    Kind {
        name: "scarlett.run",
        description: "An agent run started or ended.",
        delivery: &["poll", "push"],
        emittable: false,
        rows: Some(&["run_start", "run_end"]),
    },
    Kind {
        name: "scarlett.publish",
        description: "A run published its work.",
        delivery: &["poll", "push"],
        emittable: false,
        rows: Some(&["publish"]),
    },
    Kind {
        name: CUSTOM,
        description: "A test event sent from the development server.",
        delivery: &["poll", "push"],
        emittable: true,
        rows: None,
    },
];

#[derive(Debug, PartialEq, Eq)]
pub(super) enum EventError {
    NotFound(String),
    InvalidArguments { event: String, problem: String },
    Forbidden(String),
    TooManyStreams,
    NotEmittable,
    Internal(String),
}

impl EventError {
    fn internal(event: &str, error: &sqlx::Error) -> Self {
        tracing::error!(%error, event, "MCP event request failed");
        Self::Internal(event.to_owned())
    }

    pub(super) fn rest(&self) -> (StatusCode, &'static str) {
        match self {
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "Event not found"),
            Self::InvalidArguments { .. } => (StatusCode::BAD_REQUEST, "Invalid event arguments"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "Not allowed to use this event"),
            Self::TooManyStreams => (StatusCode::TOO_MANY_REQUESTS, "Too many open event streams"),
            Self::NotEmittable => (
                StatusCode::BAD_REQUEST,
                "This event is fed by a poll source and cannot be emitted",
            ),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Event request failed"),
        }
    }

    pub(super) fn rpc(&self) -> RpcError {
        match self {
            Self::NotFound(name) => RpcError::new(-32023, format!("Event not found: {name}"))
                .data(json!({"kind":"event","name":name})),
            Self::InvalidArguments { event, problem } => RpcError::new(
                -32602,
                format!("Invalid arguments for event \"{event}\": {problem}"),
            ),
            Self::Forbidden(name) => RpcError::new(
                -32024,
                format!("Not allowed to subscribe to event \"{name}\""),
            ),
            Self::TooManyStreams => RpcError::new(-32025, "Too many open event streams"),
            Self::NotEmittable | Self::Internal(_) => {
                let name = match self {
                    Self::Internal(name) => name.as_str(),
                    _ => CUSTOM,
                };
                RpcError::new(-32603, format!("Polling event \"{name}\" failed"))
            }
        }
    }
}

struct Entry {
    sequence: i64,
    at_ms: i64,
    expires_at: Instant,
    occurrence: Value,
}

struct Ring {
    entries: VecDeque<Entry>,
    last: i64,
    wake: watch::Sender<i64>,
}

impl Ring {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            last: 0,
            wake: watch::Sender::new(0),
        }
    }

    fn push(&mut self, at_ms: i64, occurrence: Value) {
        let now = Instant::now();
        self.expire(now);
        self.last += 1;
        self.entries.push_back(Entry {
            sequence: self.last,
            at_ms,
            expires_at: now + REPLAY_TTL,
            occurrence,
        });
        if self.entries.len() > RING_CAPACITY {
            self.entries.pop_front();
        }
        self.wake.send_replace(self.last);
    }

    fn expire(&mut self, now: Instant) {
        while self
            .entries
            .front()
            .is_some_and(|entry| entry.expires_at <= now)
        {
            self.entries.pop_front();
        }
    }

    fn resume(&mut self, after: Option<i64>, limit: usize, max_age_ms: Option<i64>) -> Page {
        let floor = max_age_ms.map(|age| now_ms().saturating_sub(age));
        if after.is_some_and(|position| position > self.last) {
            let mut page = self.read(Some(self.last), limit, floor);
            page.truncated = true;
            return page;
        }
        self.read(after, limit, floor)
    }

    fn read(&mut self, after: Option<i64>, limit: usize, floor_ms: Option<i64>) -> Page {
        self.expire(Instant::now());
        let oldest = self
            .entries
            .front()
            .map_or(self.last, |entry| entry.sequence - 1);
        let from = after.unwrap_or(oldest).max(oldest);
        let mut page = Page {
            from,
            position: from,
            truncated: after != Some(from),
            ..Page::default()
        };
        for entry in self.entries.iter().filter(|entry| entry.sequence > from) {
            if floor_ms.is_some_and(|floor| entry.at_ms < floor) {
                page.truncated = true;
            } else if page.events.len() == limit {
                page.has_more = true;
                break;
            } else {
                page.events.push(entry.occurrence.clone());
            }
            page.position = entry.sequence;
        }
        page
    }
}

#[test]
fn lagging_event_reader_resumes_after_eviction_without_duplicates() {
    let mut ring = Ring::new();
    for sequence in 1..=RING_CAPACITY + 2 {
        ring.push(100, json!(sequence));
    }
    let first = ring.read(Some(1), 2, None);
    assert!(first.truncated && first.has_more);
    assert_eq!(first.from, 2);
    assert_eq!(first.events, [json!(3), json!(4)]);
    let next = ring.read(Some(first.position), 1, None);
    assert!(!next.truncated);
    assert_eq!(next.events, [json!(5)]);
}

pub(super) struct EventLog {
    boot: String,
    rings: Mutex<HashMap<McpProject, Ring>>,
    streams: Arc<Semaphore>,
}

impl EventLog {
    pub(super) fn new() -> Self {
        Self {
            boot: format!("{}/{CUSTOM}", uuid::Uuid::new_v4()),
            rings: Mutex::default(),
            streams: Arc::new(Semaphore::new(MAX_STREAMS)),
        }
    }

    fn ring<T>(&self, project: &McpProject, work: impl FnOnce(&mut Ring) -> T) -> T {
        let mut rings = self.rings.lock().unwrap_or_else(PoisonError::into_inner);
        match rings.get_mut(project) {
            Some(ring) => work(ring),
            None => work(rings.entry(project.clone()).or_insert_with(Ring::new)),
        }
    }

    fn cursor(&self, sequence: i64) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(format!("{}:{sequence}", self.boot))
    }

    fn sequence(&self, cursor: &str) -> Option<i64> {
        let decoded = BASE64_URL_SAFE_NO_PAD.decode(cursor).ok()?;
        let (boot, sequence) = std::str::from_utf8(&decoded).ok()?.rsplit_once(':')?;
        (boot == self.boot).then(|| decimal(sequence))?
    }

    pub(super) fn emit(
        &self,
        name: &str,
        project: &McpProject,
        data: Value,
    ) -> Result<Value, EventError> {
        if kind(name)?.rows.is_some() {
            return Err(EventError::NotEmittable);
        }
        let at_ms = now_ms();
        Ok(self.ring(project, |ring| {
            let occurrence = json!({
                "eventId":format!("agent-api-test-{}", uuid::Uuid::new_v4()),
                "name":name,
                "timestamp":to_iso_string(at_ms),
                "data":data,
                "cursor":self.cursor(ring.last + 1)
            });
            ring.push(at_ms, occurrence.clone());
            occurrence
        }))
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

fn decimal(text: &str) -> Option<i64> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())?
}

fn kind(name: &str) -> Result<&'static Kind, EventError> {
    KINDS
        .iter()
        .find(|kind| kind.name == name)
        .ok_or_else(|| EventError::NotFound(name.to_owned()))
}

pub(super) fn descriptors(studio: bool) -> Vec<Value> {
    KINDS
        .iter()
        .map(|kind| {
            let mut descriptor = json!({
                "name":kind.name,
                "delivery":kind.delivery,
                "description":kind.description
            });
            if kind.rows.is_some() {
                descriptor["inputSchema"] = json!({
                    "type":"object",
                    "properties":{PROJECT_ARGUMENT:{"type":"string"}},
                    "required":[PROJECT_ARGUMENT],
                    "additionalProperties":false
                });
            }
            descriptor["payloadSchema"] = json!({"type":"object"});
            if studio {
                descriptor["emittable"] = json!(kind.emittable);
            }
            descriptor
        })
        .collect()
}

#[derive(Debug, Default)]
struct Page {
    from: i64,
    events: Vec<Value>,
    position: i64,
    has_more: bool,
    truncated: bool,
}

pub(super) struct Subscription<'a> {
    pub(super) name: &'a str,
    pub(super) arguments: Option<&'a Value>,
    pub(super) cursor: Option<&'a str>,
    pub(super) max_age_ms: Option<i64>,
}

struct Feed {
    kind: &'static Kind,
    scope: Scope,
    log: Arc<EventLog>,
}

impl Feed {
    fn open(
        log: &Arc<EventLog>,
        scope: &Scope,
        subscription: &Subscription<'_>,
    ) -> Result<Self, EventError> {
        let kind = kind(subscription.name)?;
        let invalid = |problem: &str| EventError::InvalidArguments {
            event: kind.name.to_owned(),
            problem: problem.to_owned(),
        };
        let arguments = subscription.arguments.and_then(Value::as_object);
        if kind.rows.is_some()
            && arguments.is_some_and(|given| given.keys().any(|key| key != PROJECT_ARGUMENT))
        {
            return Err(invalid("Unrecognized key"));
        }
        match arguments.and_then(|given| given.get(PROJECT_ARGUMENT)) {
            Some(Value::String(project)) if *project == scope.project.project_id => {}
            Some(Value::String(_)) => return Err(EventError::Forbidden(kind.name.to_owned())),
            None if kind.rows.is_none() => {}
            _ => return Err(invalid("factory_project_id must be a string")),
        }
        Ok(Self {
            kind,
            scope: scope.clone(),
            log: Arc::clone(log),
        })
    }

    fn cursor(&self, position: i64) -> String {
        if self.kind.rows.is_some() {
            position.to_string()
        } else {
            self.log.cursor(position)
        }
    }

    async fn head(&self) -> Result<i64, EventError> {
        match self.kind.rows {
            Some(rows) => last_event_id(&self.scope.pool, self.scope.project.key(), rows)
                .await
                .map_err(|error| EventError::internal(self.kind.name, &error)),
            None => Ok(self.log.ring(&self.scope.project, |ring| ring.last)),
        }
    }

    async fn resume(
        &self,
        cursor: &str,
        limit: usize,
        max_age_ms: Option<i64>,
    ) -> Result<Page, EventError> {
        if self.kind.rows.is_none() {
            let after = self.log.sequence(cursor);
            return Ok(self.log.ring(&self.scope.project, |ring| {
                ring.resume(after, limit, max_age_ms)
            }));
        }
        let after = decimal(cursor).ok_or_else(|| EventError::InvalidArguments {
            event: self.kind.name.to_owned(),
            problem: "cursor was not issued by this event".to_owned(),
        })?;
        self.read(after, limit, max_age_ms).await
    }

    async fn read(
        &self,
        after: i64,
        limit: usize,
        max_age_ms: Option<i64>,
    ) -> Result<Page, EventError> {
        let Some(rows) = self.kind.rows else {
            return Ok(self.log.ring(&self.scope.project, |ring| {
                ring.read(Some(after), limit, None)
            }));
        };
        let mut stored = read_events(
            &self.scope.pool,
            self.scope.project.key(),
            rows,
            after,
            i64::try_from(limit).unwrap_or(i64::MAX).saturating_add(1),
            max_age_ms,
        )
        .await
        .map_err(|error| EventError::internal(self.kind.name, &error))?;
        let has_more = stored.len() > limit;
        stored.truncate(limit);
        let position = stored.last().map_or(after, |event| event.id);
        let events = stored
            .into_iter()
            .map(|event| {
                let id = event.id.to_string();
                json!({"eventId":id,"name":self.kind.name,"timestamp":event.at,"data":event.data,"cursor":id})
            })
            .collect();
        Ok(Page {
            from: after,
            events,
            position,
            has_more,
            truncated: false,
        })
    }
}

pub(super) async fn poll(
    log: &Arc<EventLog>,
    scope: &Scope,
    subscription: &Subscription<'_>,
    max_events: Option<usize>,
) -> Result<Value, EventError> {
    let feed = Feed::open(log, scope, subscription)?;
    let limit = max_events.unwrap_or(DEFAULT_MAX_EVENTS);
    let page = match subscription.cursor {
        Some(cursor) => feed.resume(cursor, limit, subscription.max_age_ms).await?,
        None if feed.kind.rows.is_some() => feed.read(0, limit, subscription.max_age_ms).await?,
        None => Page {
            position: feed.head().await?,
            ..Page::default()
        },
    };
    let mut reply = json!({"events":page.events,"cursor":feed.cursor(page.position)});
    if page.has_more {
        reply["hasMore"] = json!(true);
    }
    if page.truncated {
        reply["truncated"] = json!(true);
    }
    Ok(reply)
}

#[derive(Debug, PartialEq)]
pub(super) enum Frame {
    Active { cursor: String, truncated: bool },
    Event(Value),
    Heartbeat { cursor: String },
    Error,
}

impl Frame {
    pub(super) fn studio(self) -> Value {
        match self {
            Self::Active { cursor, truncated } => {
                json!({"type":"active","cursor":cursor,"truncated":truncated})
            }
            Self::Event(occurrence) => json!({"type":"event","occurrence":occurrence}),
            Self::Heartbeat { cursor } => json!({"type":"heartbeat","cursor":cursor}),
            Self::Error => json!({"type":"error","message":"The event stream reported an error"}),
        }
    }

    pub(super) fn notification(self, subscription: &Value) -> Value {
        let (method, mut params) = match self {
            Self::Active { cursor, truncated } => {
                ("active", json!({"cursor":cursor,"truncated":truncated}))
            }
            Self::Event(occurrence) => ("event", occurrence),
            Self::Heartbeat { cursor } => ("heartbeat", json!({"cursor":cursor})),
            Self::Error => (
                "error",
                json!({"error":{"code":-32603,"message":"Reading events failed"}}),
            ),
        };
        params["_meta"] = json!({"io.modelcontextprotocol/subscriptionId":subscription});
        json!({"jsonrpc":"2.0","method":format!("notifications/events/{method}"),"params":params})
    }
}

pub(super) fn sse(
    headers: &HeaderMap,
    frames: impl Stream<Item = String> + Send + 'static,
) -> Response {
    let mut response = Response::new(Body::from_stream(
        frames.map(Ok::<_, std::convert::Infallible>),
    ));
    for (name, value) in [
        (header::CONTENT_TYPE, "text/event-stream"),
        (header::CACHE_CONTROL, "no-cache"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    add_cors(headers, response.headers_mut());
    response
}

struct Reauth {
    store: CredentialStore,
    credential_id: Uuid,
    next: Instant,
}

struct Live {
    feed: Feed,
    position: i64,
    wake: Option<watch::Receiver<i64>>,
    pending: VecDeque<Frame>,
    heartbeat: Instant,
    reauth: Option<Reauth>,
    closed: bool,
    failing: bool,
    more: bool,
    _permit: OwnedSemaphorePermit,
}

impl Live {
    fn take(&mut self, page: Page) {
        self.position = page.position;
        self.more = page.has_more;
        self.pending
            .extend(page.events.into_iter().map(Frame::Event));
    }

    async fn changed(wake: &mut Option<watch::Receiver<i64>>, more: bool) {
        if more {
            return;
        }
        match wake {
            Some(wake) => {
                if wake.changed().await.is_err() {
                    sleep(TABLE_INTERVAL).await;
                }
            }
            None => sleep(TABLE_INTERVAL).await,
        }
    }

    async fn reauth_wait(access: &mut Option<Reauth>) {
        match access {
            Some(access) => sleep_until(access.next).await,
            None => std::future::pending().await,
        }
    }

    async fn credential_still_active(access: &Reauth) -> bool {
        matches!(
            access
                .store
                .credential_active(access.credential_id, Timestamp::now())
                .await,
            Ok(true)
        )
    }

    async fn next(&mut self) -> Frame {
        loop {
            if self.closed {
                return Frame::Error;
            }
            if self
                .reauth
                .as_ref()
                .is_some_and(|access| access.next <= Instant::now())
            {
                let Some(access) = self.reauth.as_mut() else {
                    continue;
                };
                access.next = Instant::now() + REAUTH_INTERVAL;
                if !Self::credential_still_active(access).await {
                    self.closed = true;
                    return Frame::Error;
                }
            }
            if let Some(frame) = self.pending.pop_front() {
                self.heartbeat = Instant::now() + HEARTBEAT;
                return frame;
            }
            tokio::select! {
                () = Self::reauth_wait(&mut self.reauth) => {
                    let Some(access) = self.reauth.as_mut() else {
                        continue;
                    };
                    access.next = Instant::now() + REAUTH_INTERVAL;
                    if !Self::credential_still_active(access).await {
                        self.closed = true;
                        return Frame::Error;
                    }
                }
                () = Self::changed(&mut self.wake, self.more) => {
                    match self.feed.read(self.position, STREAM_BATCH, None).await {
                        Ok(page) => {
                            if page.truncated {
                                self.pending.push_back(Frame::Active {
                                    cursor: self.feed.cursor(page.from),
                                    truncated: true,
                                });
                            }
                            self.failing = false;
                            self.take(page);
                        }
                        Err(_) => {
                            self.more = false;
                            if !std::mem::replace(&mut self.failing, true) {
                                self.pending.push_back(Frame::Error);
                            }
                        }
                    }
                }
                () = sleep_until(self.heartbeat) => {
                    self.pending.push_back(Frame::Heartbeat { cursor: self.feed.cursor(self.position) });
                }
            }
        }
    }
}

fn head_page(head: i64) -> Page {
    Page {
        from: head,
        position: head,
        ..Page::default()
    }
}

pub(super) async fn stream(
    log: &Arc<EventLog>,
    scope: &Scope,
    subscription: &Subscription<'_>,
) -> Result<impl Stream<Item = Frame> + Send + 'static + use<>, EventError> {
    let feed = Feed::open(log, scope, subscription)?;
    let permit = Arc::clone(&log.streams)
        .try_acquire_owned()
        .map_err(|_| EventError::TooManyStreams)?;
    let (wake, page) = if feed.kind.rows.is_none() {
        log.ring(&scope.project, |ring| {
            let page = match subscription.cursor {
                Some(cursor) => {
                    ring.resume(log.sequence(cursor), STREAM_BATCH, subscription.max_age_ms)
                }
                None => head_page(ring.last),
            };
            (Some(ring.wake.subscribe()), page)
        })
    } else {
        let page = match subscription.cursor {
            Some(cursor) => {
                feed.resume(cursor, STREAM_BATCH, subscription.max_age_ms)
                    .await?
            }
            None => head_page(feed.head().await?),
        };
        (None, page)
    };
    let mut live = Live {
        pending: VecDeque::from([Frame::Active {
            cursor: feed.cursor(page.from),
            truncated: page.truncated,
        }]),
        feed,
        position: page.position,
        wake,
        heartbeat: Instant::now() + HEARTBEAT,
        reauth: scope.principal.as_ref().and_then(|principal| {
            Some(Reauth {
                store: CredentialStore::new(scope.pool.clone()),
                credential_id: principal.credential_id()?,
                next: Instant::now() + REAUTH_INTERVAL,
            })
        }),
        closed: false,
        failing: false,
        more: false,
        _permit: permit,
    };
    live.take(page);
    Ok(stream::unfold(Some(live), |live| async move {
        let mut live = live?;
        let frame = live.next().await;
        let next = (!live.closed).then_some(live);
        Some((frame, next))
    }))
}

#[cfg(test)]
#[path = "mcp-events-tests.rs"]
mod tests;
