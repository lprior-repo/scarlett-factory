//! The per-project feed: the publish side (`touchFeed`, `announceMove`), the
//! SSE frames a subscriber writes, and the access gate of
//! `routes/feed-events.js`. The HTTP framing and the 25 s keepalive timer
//! belong to the edge; this module supplies the frame text and the interval.

use serde_json::{Value, json};

use crate::broker::{Broker, BrokerError, Subscription};
use crate::event::Event;
use crate::topic::{FEED_MOVE_EVENT, FEED_TOUCHED_EVENT, Scope, feed_topic};

/// Proxies drop an idle stream, and writes cannot detect a dead peer
/// (`FEED_KEEPALIVE_MS`). The edge ticks at this interval.
pub const FEED_KEEPALIVE_MS: u64 = 25_000;

/// The comment frame written on open and on every keepalive tick.
pub const PING_FRAME: &str = ": ping\n\n";

/// The console line the original logs when a feed touch fails to publish.
pub const TOUCH_WARNING: &str = "[Factory] Failed to publish a feed touch";
/// The console line the original logs when a move's answer fails to publish.
pub const MOVE_WARNING: &str = "[Factory] Failed to publish a move's answer";

/// `touchFeed`: one frame for the whole project. Publish errors are returned
/// so the caller can log `TOUCH_WARNING`; they never fail the write.
pub fn touch_feed(broker: &dyn Broker, scope: &Scope) -> Result<(), BrokerError> {
    publish(broker, scope, FEED_TOUCHED_EVENT, json!({}))
}

/// `announceMove`: tells the project's open boards how a move ended. The
/// move is published as the event's data verbatim.
pub fn announce_move(
    broker: &dyn Broker,
    scope: &Scope,
    move_answer: Value,
) -> Result<(), BrokerError> {
    publish(broker, scope, FEED_MOVE_EVENT, move_answer)
}

fn publish(
    broker: &dyn Broker,
    scope: &Scope,
    event_type: &str,
    data: Value,
) -> Result<(), BrokerError> {
    broker.publish(
        &feed_topic(&scope.org_id, &scope.factory_project_id),
        Event {
            event_type: event_type.to_owned(),
            run_id: Some(scope.factory_project_id.clone()),
            data: Some(data),
        },
    )
}

/// The tenant the request resolved to. `org_id` is `None` when the tenant has
/// no organization and `Some("")` is treated the same way, as in the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantContext {
    pub org_id: Option<String>,
}

/// Why the stream request is refused. Each maps to one HTTP status and body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateError {
    Unauthorized,
    OrganizationRequired,
    ProjectNotFound,
}

impl GateError {
    pub fn status(self) -> u16 {
        match self {
            GateError::Unauthorized => 401,
            GateError::OrganizationRequired => 403,
            GateError::ProjectNotFound => 404,
        }
    }

    /// The JSON body the original sends (`c.json(...)`), without a trailing newline.
    pub fn body(self) -> String {
        let value = match self {
            GateError::Unauthorized => json!({ "error": "unauthorized" }),
            GateError::OrganizationRequired => json!({
                "error": "organization_required",
                "message": "The board stream requires an organization.",
            }),
            GateError::ProjectNotFound => json!({ "error": "Project not found" }),
        };
        value.to_string()
    }
}

/// Whether the stored project exists for this org. The storage slice owns
/// the store; `ensureReady` is the caller's concern.
pub trait ProjectLookup {
    fn project_exists(&self, org_id: &str, project_id: &str) -> bool;
}

/// The access gate, in the original's order: tenant, organization, project id
/// shape (case-insensitive UUID, not normalized), then existence in the org.
pub fn gate(
    tenant: Option<&TenantContext>,
    project_id: &str,
    projects: &dyn ProjectLookup,
) -> Result<Scope, GateError> {
    let tenant = tenant.ok_or(GateError::Unauthorized)?;
    let org_id = tenant
        .org_id
        .as_deref()
        .filter(|org| !org.is_empty())
        .ok_or(GateError::OrganizationRequired)?;
    if !is_uuid(project_id) || !projects.project_exists(org_id, project_id) {
        return Err(GateError::ProjectNotFound);
    }
    Ok(Scope {
        org_id: org_id.to_owned(),
        factory_project_id: project_id.to_owned(),
    })
}

/// `UUID_RE`: `8-4-4-4-12` hex digits, either case, nothing else.
pub fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// One open stream on a project's feed. Dropping it unsubscribes, which is
/// the original's `finally` (unsubscribe on abort).
pub struct FeedStream {
    subscription: Subscription,
}

impl FeedStream {
    /// Subscribes from the latest point. Backlog is never replayed, so a
    /// reconnecting client starts empty whatever it sent for `Last-Event-ID`.
    pub fn open(broker: &dyn Broker, scope: &Scope) -> Result<Self, BrokerError> {
        let subscription =
            broker.subscribe(&feed_topic(&scope.org_id, &scope.factory_project_id))?;
        Ok(Self { subscription })
    }

    /// SSE text for every event waiting, in publish order.
    pub fn drain(&self) -> String {
        self.subscription.drain().iter().map(frame_for).collect()
    }
}

/// The SSE frame for one feed event. A move carries its data (`null` and
/// absent both become `{}`); every other event type is a bare `feed` frame.
pub fn frame_for(event: &Event) -> String {
    if event.event_type == FEED_MOVE_EVENT {
        let data = match &event.data {
            None | Some(Value::Null) => json!({}),
            Some(value) => value.clone(),
        };
        format!("event: move\ndata: {data}\n\n")
    } else {
        "event: feed\ndata: {}\n\n".to_owned()
    }
}
