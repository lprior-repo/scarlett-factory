//! Replays every case of `fixtures/dispatch.json`, captured from the original
//! `dispatchGitLabWebhook` (see `rust/MAP.md`, "factory-gitlab capture method").
//!
//! Real ports under test: classification, the sender gate, the subscription
//! loop, tenant run context (`subscription_run_context` over the fixture's
//! session table), signal construction, retirement, and the error mapping.
//! The session resolver (`resolveSubscriptionSession`) is unported, so its
//! outcome is scripted per case from the capture (live session, no session, or
//! its own error). Its internal log entries (`queryThreadById`, `threadSwitch`,
//! `getBySessionId`) are therefore not compared.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;

use factory_gitlab::subscriptions::{Subscription, SubscriptionFields, SubscriptionStore};
use factory_gitlab::webhook_classify::GitLabNotification;
use factory_gitlab::webhook_dispatch::{
    DispatchError, DispatchObserver, NotificationSession, Ports, SubscriptionSessionResolver,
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

/// The JS `throw` text when no GitLab integration is configured.
const GITLAB_REQUIRED: &str = "GitLab integration is required to load webhook subscriptions.";

/// Ordered dispatch events: sent signals, store writes, and observer callbacks.
#[derive(Default)]
struct Log(RefCell<Vec<Value>>);

impl Log {
    fn push(&self, event: Value) {
        self.0.borrow_mut().push(event);
    }
}

struct Store<'l> {
    rows: Vec<Subscription>,
    list_throws: bool,
    retire_throws: bool,
    log: &'l Log,
}

fn unported(call: &str) -> Failure {
    Failure(format!("replay store does not serve {call}"))
}

impl SubscriptionStore for Store<'_> {
    type Error = Failure;

    fn list_by_target(&self, _target_key: &str) -> Result<Vec<Subscription>, Failure> {
        if self.list_throws {
            return Err(Failure("db down".to_owned()));
        }
        Ok(self.rows.clone())
    }
    fn list_by_session(&self, _session_id: Option<&str>) -> Result<Vec<Subscription>, Failure> {
        Err(unported("list_by_session"))
    }
    fn list_by_thread(
        &self,
        _resource_id: &str,
        _thread_id: &str,
    ) -> Result<Vec<Subscription>, Failure> {
        Err(unported("list_by_thread"))
    }
    fn create(&self, _fields: SubscriptionFields) -> Result<Subscription, Failure> {
        Err(unported("create"))
    }
    fn update_status(&self, id: &str, status: &str) -> Result<(), Failure> {
        if self.retire_throws {
            return Err(Failure("retire failed".to_owned()));
        }
        self.log
            .push(json!({ "op": "updateStatus", "id": id, "status": status }));
        Ok(())
    }
    fn delete(&self, _id: &str) -> Result<(), Failure> {
        Err(unported("delete"))
    }
}

struct Members {
    access: HashMap<String, i64>,
    throws: bool,
}

impl GitLabMemberAccess for Members {
    fn member_access_level(
        &self,
        _connection_id: &str,
        _project_id: i64,
        username: &str,
    ) -> Result<Option<i64>, Failure> {
        if self.throws {
            return Err(Failure("member lookup failed".to_owned()));
        }
        Ok(self.access.get(username).copied())
    }
}

/// The fixture's session table: each session's factory org, and no user.
struct Sessions(HashMap<String, String>);

impl SessionLookup for Sessions {
    fn get_by_session_id(&self, session_id: &str) -> Result<Option<SessionRow>, Failure> {
        Ok(self.0.get(session_id).map(|org| SessionRow {
            user_id: None,
            org_id: Some(org.clone()),
            project_repository_id: None,
        }))
    }
}

struct Primer;

impl TenantCredentialPrimer for Primer {
    fn prime(&self, _user: &RequestUser) -> Result<(), Failure> {
        Ok(())
    }
}

/// What `resolveSubscriptionSession` did in the capture, per case.
enum Resolution {
    /// A live session; dispatch then resolves the run context itself.
    Live,
    /// No session to wake (`Ok(None)`).
    NoSession,
    /// The resolver's own error text.
    Fail(String),
}

struct Resolver<'l> {
    log: &'l Log,
    resolution: Resolution,
    signal_throws: bool,
}

impl SubscriptionSessionResolver for Resolver<'_> {
    fn resolve<'s>(
        &'s self,
        _subscription: &Subscription,
        _run_context: &dyn Fn() -> Result<Option<RequestUser>, Failure>,
    ) -> Result<Option<Box<dyn NotificationSession + 's>>, Failure> {
        match &self.resolution {
            Resolution::Live => Ok(Some(Box::new(Session {
                log: self.log,
                signal_throws: self.signal_throws,
            }))),
            Resolution::NoSession => Ok(None),
            Resolution::Fail(message) => Err(Failure(message.clone())),
        }
    }
}

struct Session<'l> {
    log: &'l Log,
    signal_throws: bool,
}

impl NotificationSession for Session<'_> {
    fn send_notification_signal(&self, signal: &Value, user: &RequestUser) -> Result<(), Failure> {
        self.log
            .push(json!({ "signal": signal, "user": user.to_json() }));
        if self.signal_throws {
            return Err(Failure("signal rejected".to_owned()));
        }
        Ok(())
    }
}

impl DispatchObserver for Log {
    fn connection_mismatch(&self, subscription: &Subscription) {
        self.push(json!({ "cb": "connectionMismatch", "id": subscription.id }));
    }
    fn target_skipped(&self, subscription: &Subscription) {
        self.push(json!({ "cb": "targetSkipped", "id": subscription.id }));
    }
    fn target_error(&self, subscription: &Subscription, error: &Failure) {
        self.push(json!({
            "cb": "targetError",
            "id": subscription.id,
            "message": error.0,
        }));
    }
    fn sender_rejected(&self, notification: &GitLabNotification) {
        self.push(json!({ "cb": "senderRejected", "kind": kind_wire(notification.kind) }));
    }
}

fn str_of<'a>(input: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("input.{key} is not a string").into())
}

fn flag(input: &Value, key: &str) -> bool {
    input[key].as_bool().unwrap_or(false)
}

/// The resolver's outcome in each capture case. Its inner store and thread
/// calls are not replayed; only the outcome it hands to dispatch is.
fn resolution_for(name: &str) -> Resolution {
    match name {
        "no-session-skipped" | "thread-missing-skipped" => Resolution::NoSession,
        "session-binding-missing-target-error" => {
            Resolution::Fail("GitLab subscription sub-1 is missing its session binding.".to_owned())
        }
        "session-missing-target-error" => Resolution::Fail(
            "GitLab subscription sub-1 has no Factory session sess-1 to run as.".to_owned(),
        ),
        _ => Resolution::Live,
    }
}

/// The fixture's expected events: signals reduced to signal and user, store
/// writes, and observer callbacks, in capture order. Other store and resolver
/// ops are not compared.
fn expected_events(case: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let log = case["log"].as_array().ok_or("log is not an array")?;
    let mut events = Vec::new();
    for entry in log {
        match entry.get("op").and_then(Value::as_str) {
            Some("sendNotificationSignal") => {
                events.push(json!({ "signal": entry["signal"], "user": entry["user"] }));
            }
            Some("updateStatus") => events.push(entry.clone()),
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
    let sessions: HashMap<String, String> = match &input["sessions"] {
        Value::Null => HashMap::new(),
        value => value
            .as_object()
            .ok_or("sessions is not an object")?
            .iter()
            .map(|(id, row)| {
                let org = row["factoryOrgId"]
                    .as_str()
                    .ok_or("factoryOrgId is not a string")?;
                Ok((id.clone(), org.to_owned()))
            })
            .collect::<Result<_, Box<dyn Error>>>()?,
    };
    let parsed = ParsedGitLabWebhook {
        event: str_of(input, "event")?.to_owned(),
        delivery_id: str_of(input, "deliveryId")?.to_owned(),
        instance_host: input["instanceHost"].as_str().map(str::to_owned),
        payload: input["payload"].clone(),
    };
    let source = input["sourceConnectionId"].as_str();
    let name = str_of(case, "name")?;

    let log = Log::default();
    let store = Store {
        rows,
        list_throws: flag(input, "listThrows"),
        retire_throws: flag(input, "retireThrows"),
        log: &log,
    };
    let members = Members {
        access,
        throws: flag(input, "accessThrows"),
    };
    let sessions = Sessions(sessions);
    let resolver = Resolver {
        log: &log,
        resolution: resolution_for(name),
        signal_throws: flag(input, "signalThrows"),
    };
    let ports = Ports {
        store: &store,
        member_access: Arc::new(members),
        sessions: &sessions,
        primer: &Primer,
        resolver: &resolver,
    };
    let ports = (!flag(input, "noGitlab")).then_some(&ports);

    let actual = match dispatch_gitlab_webhook(&parsed, ports, source, &log) {
        Ok(outcome) => json!({
            "delivered": outcome.delivered,
            "failed": outcome.failed,
            "skipped": outcome.skipped,
            "ignored": outcome.ignored,
        }),
        Err(DispatchError::GitLabRequired) => json!({ "thrown": GITLAB_REQUIRED }),
        Err(DispatchError::Listing(failure)) => json!({ "thrown": failure.0 }),
    };
    if actual != case["result"] {
        return Err(format!("result {actual} != {}", case["result"]).into());
    }
    let actual_events = log.0.into_inner();
    let expected = expected_events(case)?;
    if actual_events != expected {
        return Err(format!("events {actual_events:?} != {expected:?}").into());
    }
    Ok(())
}

#[test]
fn dispatch_matches_original_capture() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    for case in &cases {
        let name = str_of(case, "name")?;
        run_case(case).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}
