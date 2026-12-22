use serde_json::{Value, json};

use crate::feed::broker::{Broker, BrokerError, Subscription};
use crate::feed::event::Event;
use crate::feed::topic::{FEED_MOVE_EVENT, FEED_TOUCHED_EVENT, Scope, feed_topic};

pub const FEED_KEEPALIVE_MS: u64 = 25_000;

pub const PING_FRAME: &str = ": ping\n\n";

pub const TOUCH_WARNING: &str = "[Factory] Failed to publish a feed touch";
pub const MOVE_WARNING: &str = "[Factory] Failed to publish a move's answer";

pub fn touch_feed(broker: &dyn Broker, scope: &Scope) -> Result<(), BrokerError> {
    publish(broker, scope, FEED_TOUCHED_EVENT, json!({}))
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantContext {
    pub org_id: Option<String>,
}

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

pub trait ProjectLookup {
    fn project_exists(&self, org_id: &str, project_id: &str) -> bool;
}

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

pub fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

pub struct FeedStream {
    subscription: Subscription,
}

impl FeedStream {
    pub fn open(broker: &dyn Broker, scope: &Scope) -> Result<Self, BrokerError> {
        let subscription =
            broker.subscribe(&feed_topic(&scope.org_id, &scope.factory_project_id))?;
        Ok(Self { subscription })
    }

    pub fn drain(&self) -> String {
        self.subscription.drain().iter().map(frame_for).collect()
    }
}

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
