//! Replays the sender-gate and delivery cases of `fixtures/dispatch.json`,
//! captured from the original `dispatchGitLabWebhook` (see `rust/MAP.md`,
//! "factory-gitlab capture method"). The session resolver is an unported
//! dependency, so it is scripted here to always hand back a live session.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;

use factory_gitlab::subscriptions::{Subscription, SubscriptionFields, SubscriptionStore};
use factory_gitlab::webhook_classify::GitLabNotification;
use factory_gitlab::webhook_dispatch::{
    DispatchObserver, NotificationSession, Ports, SubscriptionSessionResolver,
    dispatch_gitlab_webhook,
};
use factory_gitlab::webhook_signal::kind_wire;
use factory_integration_core::Failure;
use factory_integration_core::member_access::GitLabMemberAccess;
use factory_integration_core::subscription_session::{
    RequestUser, SessionLookup, SessionRow, TenantCredentialPrimer,
};
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/dispatch.json");

/// The cases this replay covers. The rest of the capture is not yet replayed
/// (see `rust/MAP.md`).
const CASES: [&str; 4] = [
    "approved-trusted-delivers",
    "approved-low-access-rejected",
    "review-comment-trusted-member",
    "review-comment-untrusted-member",
];

/// Subscription rows for one target; retirement is not exercised by these cases.
struct Store {
    rows: Vec<Subscription>,
}

fn unported(call: &str) -> Failure {
    Failure(format!("replay store does not serve {call}"))
}

impl SubscriptionStore for Store {
    type Error = Failure;

    fn list_by_target(&self, _target_key: &str) -> Result<Vec<Subscription>, Failure> {
        Ok(self.rows.clone())
    }
    fn list_by_session(&self, _session_id: Option<&str>) -> Result<Vec<Subscription>, Failure> {
        Err(unported("list_by_session"))
    }
    fn list_by_thread(&self, _resource_id: &str, _thread_id: &str) -> Result<Vec<Subscription>, Failure> {
        Err(unported("list_by_thread"))
    }
    fn create(&self, _fields: SubscriptionFields) -> Result<Subscription, Failure> {
        Err(unported("create"))
    }
    fn update_status(&self, _id: &str, _status: &str) -> Result<(), Failure> {
        Err(unported("update_status"))
    }
    fn delete(&self, _id: &str) -> Result<(), Failure> {
        Err(unported("delete"))
    }
}

struct Members(HashMap<String, i64>);

impl GitLabMemberAccess for Members {
    fn member_access_level(
        &self,
        _connection_id: &str,
        _project_id: i64,
        username: &str,
    ) -> Result<Option<i64>, Failure> {
        Ok(self.0.get(username).copied())
    }
}

struct Primer;

impl TenantCredentialPrimer for Primer {
    fn prime(&self, _user: &RequestUser) -> Result<(), Failure> {
        Ok(())
    }
}

struct NoSessions;

impl SessionLookup for NoSessions {
    fn get_by_session_id(&self, _session_id: &str) -> Result<Option<SessionRow>, Failure> {
        Err(unported("get_by_session_id"))
    }
}

/// Records dispatch events in order: sent signals and observer callbacks.
#[derive(Default)]
struct Recorder {
    events: RefCell<Vec<Value>>,
}

impl SubscriptionSessionResolver for Recorder {
    fn resolve<'s>(
        &'s self,
        _subscription: &Subscription,
        _run_context: &dyn Fn() -> Result<Option<RequestUser>, Failure>,
    ) -> Result<Option<Box<dyn NotificationSession + 's>>, Failure> {
        Ok(Some(Box::new(Session { recorder: self })))
    }
}

struct Session<'r> {
    recorder: &'r Recorder,
}

impl NotificationSession for Session<'_> {
    fn send_notification_signal(&self, signal: &Value, user: &RequestUser) -> Result<(), Failure> {
        self.recorder
            .events
            .borrow_mut()
            .push(json!({ "signal": signal, "user": user.to_json() }));
        Ok(())
    }
}

impl DispatchObserver for Recorder {
    fn connection_mismatch(&self, subscription: &Subscription) {
        self.events
            .borrow_mut()
            .push(json!({ "cb": "connectionMismatch", "id": subscription.id }));
    }
    fn target_skipped(&self, subscription: &Subscription) {
        self.events
            .borrow_mut()
            .push(json!({ "cb": "targetSkipped", "id": subscription.id }));
    }
    fn target_error(&self, subscription: &Subscription, error: &Failure) {
        self.events.borrow_mut().push(json!({
            "cb": "targetError",
            "id": subscription.id,
            "message": error.0,
        }));
    }
    fn sender_rejected(&self, notification: &GitLabNotification) {
        self.events
            .borrow_mut()
            .push(json!({ "cb": "senderRejected", "kind": kind_wire(notification.kind) }));
    }
}

fn str_of<'a>(input: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("input.{key} is not a string").into())
}

/// The fixture's expected events: `sendNotificationSignal` entries reduced to
/// their signal and user, and the observer callbacks, in capture order.
fn expected_events(case: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let log = case["log"].as_array().ok_or("log is not an array")?;
    let mut events = Vec::new();
    for entry in log {
        match entry.get("op").and_then(Value::as_str) {
            Some("sendNotificationSignal") => {
                events.push(json!({ "signal": entry["signal"], "user": entry["user"] }));
            }
            Some(_) => {}
            None if entry.get("cb").is_some() => events.push(entry.clone()),
            None => return Err(format!("unexpected log entry {entry}").into()),
        }
    }
    Ok(events)
}

fn run_case(case: &Value) -> Result<(), Box<dyn Error>> {
    let input = &case["input"];
    let rows: Vec<Subscription> = serde_json::from_value(input["rows"].clone())?;
    let access: HashMap<String, i64> = match &input["access"] {
        Value::Null => HashMap::new(),
        value => serde_json::from_value(value.clone())?,
    };
    let parsed = ParsedGitLabWebhook {
        event: str_of(input, "event")?.to_owned(),
        delivery_id: str_of(input, "deliveryId")?.to_owned(),
        instance_host: input["instanceHost"].as_str().map(str::to_owned),
        payload: input["payload"].clone(),
    };
    let source = input["sourceConnectionId"].as_str();

    let store = Store { rows };
    let recorder = Recorder::default();
    let ports = Ports {
        store: &store,
        member_access: Arc::new(Members(access)),
        sessions: &NoSessions,
        primer: &Primer,
        resolver: &recorder,
    };
    let outcome = dispatch_gitlab_webhook(&parsed, Some(&ports), source, &recorder)
        .map_err(|error| format!("{error:?}"))?;

    let actual_result = json!({
        "delivered": outcome.delivered,
        "failed": outcome.failed,
        "skipped": outcome.skipped,
        "ignored": outcome.ignored,
    });
    if actual_result != case["result"] {
        return Err(format!("result {actual_result} != {}", case["result"]).into());
    }
    let actual_events = recorder.events.into_inner();
    let expected = expected_events(case)?;
    if actual_events != expected {
        return Err(format!("events {actual_events:?} != {expected:?}").into());
    }
    Ok(())
}

#[test]
fn dispatch_matches_original_capture() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    for name in CASES {
        let case = cases
            .iter()
            .find(|case| case.get("name").and_then(Value::as_str) == Some(name))
            .ok_or_else(|| format!("fixture has no case {name}"))?;
        run_case(case).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}
