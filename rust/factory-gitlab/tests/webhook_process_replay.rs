//! Replays fixtures/webhook_process.json, captured from the original
//! `handleGitLabWebhook` (direct) and `handleGitLabConnectEvent` (Connect),
//! both running the shared `processGitLabWebhook` composition (see rust/MAP.md,
//! "factory-gitlab capture method").
//!
//! The direct route authenticates the shared secret + `X-Gitlab-Token`, parses
//! the delivery, then runs the composition. The Connect handler refuses
//! unverified events, projects the platform body to a parsed delivery with the
//! deterministic `platform:<connection>:<dedupe>` id, and forwards it to the
//! real `ProcessGitLabWebhook` processor. Both paths share the ONE composition:
//! supported-event gate, rule ingest, controller-gated session dispatch, and
//! the console/journal observers.
//!
//! External ports are faked: ingest, subscription store, member access,
//! session controller, session lookup, tenant primer, console and target-error
//! journal. Everything logs to one shared `Arc<Mutex<Vec<Value>>>` so the
//! ordered call sequence is compared byte-for-byte. No live GitLab requests.
//!
//! ```text
//! cargo test -p factory-gitlab --test webhook_process_replay
//! ```

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};

use factory_gitlab::connect_events::{
    ConnectEventDelivery, ConnectEventDependencies, PlatformLog, handle_gitlab_connect_event,
    write_platform_log,
};
use factory_gitlab::subscriptions::{Subscription, SubscriptionFields, SubscriptionStore};
use factory_gitlab::webhook::{
    FactoryEventIngest, ProcessError, ProcessGitLabWebhook, TargetErrorJournal, WebhookConsole,
    handle_gitlab_webhook,
};
use factory_gitlab::webhook_dispatch::{DispatchError, NotificationSender};
use factory_integration_core::Failure;
use factory_integration_core::member_access::GitLabMemberAccess;
use factory_integration_core::session_resolve::{
    ControllerSession, NewSession, SessionController, ThreadRecord,
};
use factory_integration_core::subscription_session::{
    RequestUser, SessionLookup, SessionRow, TenantCredentialPrimer,
};
use mastra_contracts::gitlab_webhook_request::{GitLabWebhookHeaders, ParsedGitLabWebhook};
use mastra_memory::org_seed::SessionState;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/webhook_process.json");
const GITLAB_REQUIRED: &str = "GitLab integration is required to load webhook subscriptions.";

/// Calls and callbacks in capture order, shared by every fake in one case.
type Log = Arc<Mutex<Vec<Value>>>;

fn push(log: &Log, event: Value) {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(event);
}

// ---- subscription store -------------------------------------------------

struct Store {
    rows: Vec<Subscription>,
    log: Log,
}

fn unported(call: &str) -> Failure {
    Failure(format!("replay store does not serve {call}"))
}

impl SubscriptionStore for Store {
    type Error = Failure;

    fn list_by_target(&self, target_key: &str) -> Result<Vec<Subscription>, Failure> {
        push(
            &self.log,
            json!({ "op": "listByTarget", "key": target_key }),
        );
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
        push(
            &self.log,
            json!({ "op": "updateStatus", "id": id, "status": status }),
        );
        Ok(())
    }
    fn delete(&self, _id: &str) -> Result<(), Failure> {
        Err(unported("delete"))
    }
}

// ---- member access ------------------------------------------------------

struct Members {
    log: Log,
    access: HashMap<String, i64>,
}

impl GitLabMemberAccess for Members {
    fn member_access_level(
        &self,
        connection_id: &str,
        project_id: &str,
        username: &str,
    ) -> Result<Option<i64>, Failure> {
        push(
            &self.log,
            json!({
                "op": "memberAccess",
                "conn": connection_id,
                "projectId": project_id,
                "username": username,
            }),
        );
        Ok(self.access.get(username).copied())
    }
}

// ---- tenant primer ------------------------------------------------------

struct Primer;

impl TenantCredentialPrimer for Primer {
    fn prime(&self, _user: &RequestUser) -> Result<(), Failure> {
        Ok(())
    }
}

// ---- session state / controller ----------------------------------------

struct FakeState {
    data: Map<String, Value>,
}

impl SessionState for FakeState {
    type Error = Failure;

    fn snapshot(&self) -> Map<String, Value> {
        self.data.clone()
    }

    fn set(&mut self, _updates: Map<String, Value>) -> Result<(), Failure> {
        Err(Failure("replay session state has no set".to_owned()))
    }
}

struct FakeSession {
    log: Log,
    thread_id: String,
    state: FakeState,
    signal_throws: Option<String>,
}

impl ControllerSession for FakeSession {
    type State = FakeState;

    fn thread_id(&self) -> String {
        self.thread_id.clone()
    }

    fn state(&mut self) -> Option<&mut FakeState> {
        Some(&mut self.state)
    }

    fn switch_thread(&mut self, thread_id: &str, user: &RequestUser) -> Result<(), Failure> {
        push(
            &self.log,
            json!({
                "op": "threadSwitch",
                "threadId": thread_id,
                "emitEvent": false,
                "user": user.to_json(),
            }),
        );
        self.thread_id = thread_id.to_owned();
        Ok(())
    }
}

impl NotificationSender for FakeSession {
    fn send_notification_signal(&self, signal: &Value, user: &RequestUser) -> Result<(), Failure> {
        push(
            &self.log,
            json!({ "op": "sendNotificationSignal", "signal": signal, "user": user.to_json() }),
        );
        if let Some(message) = &self.signal_throws {
            return Err(Failure(message.clone()));
        }
        Ok(())
    }
}

/// The controller: `queryThreadById` is logged; `getSession` reads the case's
/// session table without logging, as the harness does.
struct FakeController {
    log: Log,
    threads: Value,
    sessions: Value,
    signal_throws: Option<String>,
}

impl SessionController for FakeController {
    type Session = FakeSession;

    fn query_thread_by_id(&self, thread_id: &str) -> Result<Option<ThreadRecord>, Failure> {
        push(
            &self.log,
            json!({ "op": "queryThreadById", "threadId": thread_id }),
        );
        Ok(match &self.threads[thread_id] {
            Value::Null => None,
            entry => Some(ThreadRecord {
                resource_id: entry["resourceId"].as_str().map(str::to_owned),
            }),
        })
    }

    fn get_session(&self, session_id: &str) -> Result<Option<FakeSession>, Failure> {
        let entry = &self.sessions[session_id];
        if entry.is_null() {
            return Ok(None);
        }
        let mut data = Map::new();
        if let Some(org) = entry.get("factoryOrgId") {
            data.insert("factoryOrgId".to_owned(), org.clone());
        }
        Ok(Some(FakeSession {
            log: Arc::clone(&self.log),
            thread_id: entry["threadId"].as_str().unwrap_or("thr-1").to_owned(),
            state: FakeState { data },
            signal_throws: self.signal_throws.clone(),
        }))
    }

    fn create_session(&self, _session: NewSession<'_>) -> Result<FakeSession, Failure> {
        Err(Failure("createSession not expected".to_owned()))
    }
}

/// `sourceControlStorage.sessions.getBySessionId`, served from the case's
/// `sessionRows`.
struct FakeLookup {
    log: Log,
    rows: Value,
}

impl SessionLookup for FakeLookup {
    fn get_by_session_id(&self, session_id: &str) -> Result<Option<SessionRow>, Failure> {
        push(
            &self.log,
            json!({ "op": "getBySessionId", "id": session_id }),
        );
        let row = &self.rows[session_id];
        Ok((!row.is_null()).then(|| SessionRow {
            user_id: row["userId"].as_str().map(str::to_owned),
            org_id: row["orgId"].as_str().map(str::to_owned),
            project_repository_id: row["projectRepositoryId"].as_str().map(str::to_owned),
        }))
    }
}

// ---- ingest -------------------------------------------------------------

struct Ingest {
    log: Log,
    fail_with: Option<String>,
}

impl FactoryEventIngest for Ingest {
    type Error = String;

    fn ingest(&mut self, delivery: &ParsedGitLabWebhook) -> Result<(), String> {
        push(
            &self.log,
            json!({
                "ingest": true,
                "event": delivery.event,
                "deliveryId": delivery.delivery_id,
            }),
        );
        match &self.fail_with {
            Some(message) => Err(message.clone()),
            None => Ok(()),
        }
    }
}

// ---- console ------------------------------------------------------------

struct Console {
    log: Log,
}

impl WebhookConsole for Console {
    fn info(&self, message: &str, rest: Vec<Value>) {
        push(
            &self.log,
            json!({ "console": "info", "message": message, "rest": rest }),
        );
    }
    fn warn(&self, message: &str) {
        push(&self.log, json!({ "console": "warn", "message": message }));
    }
}

// ---- target-error journal ----------------------------------------------

struct Journal {
    log: Log,
}

impl TargetErrorJournal for Journal {
    fn journal(&self, subscription: &Subscription, error: &Failure) {
        push(
            &self.log,
            json!({
                "journal": true,
                "subscriptionId": subscription.id,
                "threadId": subscription.fields.thread_id,
                "message": error.0,
            }),
        );
    }
}

// ---- platform log -------------------------------------------------------

struct PlatformLogRecorder {
    lines: RefCell<Vec<String>>,
}

impl PlatformLog for PlatformLogRecorder {
    fn info(&self, message: &str, fields: Value) {
        self.lines
            .borrow_mut()
            .push(write_platform_log("info", message, &fields));
    }
    fn warn(&self, message: &str, fields: Value) {
        self.lines
            .borrow_mut()
            .push(write_platform_log("warn", message, &fields));
    }
}

// ---- helpers ------------------------------------------------------------

fn str_of<'a>(input: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("input.{key} is not a string").into())
}

fn flag(input: &Value, key: &str) -> bool {
    input[key].as_bool().unwrap_or(false)
}

/// A table the harness defaults when the case leaves it `undefined` (`null` in
/// the fixture).
fn table_or_default(value: &Value, default: Value) -> Value {
    match value {
        Value::Null => default,
        table => table.clone(),
    }
}

fn build_headers(input: &Value) -> Result<GitLabWebhookHeaders<'_>, Box<dyn Error>> {
    let headers = &input["headers"];
    Ok(GitLabWebhookHeaders {
        event: headers["X-Gitlab-Event"].as_str(),
        token: headers["X-Gitlab-Token"].as_str(),
        webhook_id: headers["Webhook-Id"].as_str(),
        idempotency_key: headers["Idempotency-Key"].as_str(),
        gitlab_webhook_uuid: headers["GitLab-Webhook-UUID"].as_str(),
        gitlab_event_uuid: headers["GitLab-Event-UUID"].as_str(),
        instance: headers["X-Gitlab-Instance"].as_str(),
    })
}

fn build_connect_event(input: &Value) -> Result<ConnectEventDelivery<'_>, Box<dyn Error>> {
    let event = &input["event"];
    Ok(ConnectEventDelivery {
        connection_id: str_of(event, "connectionId")?,
        dedupe_key: str_of(event, "dedupeKey")?,
        unverified: event["unverified"].as_bool().unwrap_or(false),
        id: str_of(event, "id")?,
        event_type: str_of(event, "eventType")?,
        payload: event["payload"].clone(),
    })
}

fn process_error_message(error: &ProcessError<String>) -> String {
    match error {
        ProcessError::Ingest(message) => message.clone(),
        ProcessError::Dispatch(DispatchError::GitLabRequired) => GITLAB_REQUIRED.to_owned(),
        ProcessError::Dispatch(DispatchError::Listing(failure)) => failure.0.clone(),
    }
}

fn run_case(case: &Value) -> Result<(), Box<dyn Error>> {
    let route = str_of(case, "route")?;
    let input = &case["input"];
    let log: Log = Log::default();

    let rows: Vec<Subscription> = serde_json::from_value(input["rows"].clone())?;
    let access: HashMap<String, i64> = match &input["access"] {
        Value::Null => HashMap::new(),
        value => serde_json::from_value(value.clone())?,
    };

    let store = Store {
        rows,
        log: Arc::clone(&log),
    };
    let members = Members {
        log: Arc::clone(&log),
        access,
    };
    let controller = FakeController {
        log: Arc::clone(&log),
        threads: table_or_default(
            &input["threads"],
            json!({ "thr-1": { "resourceId": "proj-1" } }),
        ),
        sessions: table_or_default(
            &input["sessions"],
            json!({ "sess-1": { "factoryOrgId": "org_1" } }),
        ),
        signal_throws: input["signalThrows"].as_str().map(str::to_owned),
    };
    let lookup = FakeLookup {
        log: Arc::clone(&log),
        rows: table_or_default(&input["sessionRows"], json!({})),
    };
    let mut ingest = Ingest {
        log: Arc::clone(&log),
        fail_with: input["ingestFails"].as_str().map(str::to_owned),
    };
    let mut console = Console {
        log: Arc::clone(&log),
    };
    let mut journal = Journal {
        log: Arc::clone(&log),
    };
    let mut platform_log = PlatformLogRecorder {
        lines: RefCell::new(Vec::new()),
    };

    let ingest = if flag(input, "ingest") {
        Some(&mut ingest)
    } else {
        None
    };
    let controller = if flag(input, "controller") {
        Some(&controller)
    } else {
        None
    };

    let mut webhook = ProcessGitLabWebhook {
        ingest,
        controller,
        store: &store,
        member_access: Arc::new(members),
        sessions: &lookup,
        primer: &Primer,
        console: &mut console,
    };

    let mut dropped_count = 0usize;
    let result = match route {
        "direct" => {
            let headers = build_headers(input)?;
            let raw_body = input["body"].as_str().ok_or("input.body is not a string")?;
            let secret = input["secret"].as_str().unwrap_or_default();
            match handle_gitlab_webhook(
                secret,
                headers,
                raw_body.as_bytes(),
                &mut webhook,
                &mut journal,
            ) {
                Ok(outcome) => json!({ "status": outcome.status(), "body": outcome.body() }),
                Err(error) => json!({ "thrown": process_error_message(&error) }),
            }
        }
        "connect" => {
            let event = build_connect_event(input)?;
            let mut on_drop = || dropped_count += 1;
            let mut deps = ConnectEventDependencies {
                processor: &mut webhook,
                log: &mut platform_log,
                on_unverified_dropped: Some(&mut on_drop),
            };
            match handle_gitlab_connect_event(&event, &mut deps) {
                Ok(()) => json!({ "ok": true }),
                Err(error) => json!({ "thrown": process_error_message(&error) }),
            }
        }
        other => return Err(format!("unknown route {other}").into()),
    };

    let expected = &case["expect"];
    if result != expected["result"] {
        return Err(format!("result {result} != {}", expected["result"]).into());
    }
    let actual_events = Value::Array(log.lock().unwrap_or_else(PoisonError::into_inner).clone());
    if actual_events != expected["log"] {
        return Err(format!("events {actual_events} != {}", expected["log"]).into());
    }
    let expected_dropped = expected["droppedCount"].as_u64().unwrap_or(0);
    if dropped_count as u64 != expected_dropped {
        return Err(format!("droppedCount {dropped_count} != {expected_dropped}").into());
    }
    let platform_logs = Value::Array(
        platform_log
            .lines
            .borrow()
            .iter()
            .cloned()
            .map(Value::String)
            .collect(),
    );
    if platform_logs != expected["platformLogs"] {
        return Err(format!(
            "platformLogs {platform_logs} != {}",
            expected["platformLogs"]
        )
        .into());
    }
    Ok(())
}

#[test]
fn webhook_process_matches_original_capture() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    for case in &cases {
        let name = str_of(case, "name")?;
        run_case(case).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}
