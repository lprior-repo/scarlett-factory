use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};

use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use scarlett_runtime::gitlab::subscriptions::{
    Subscription, SubscriptionFields, SubscriptionStore,
};
use scarlett_runtime::gitlab::webhook_classify::GitLabNotification;
use scarlett_runtime::gitlab::webhook_dispatch::{
    DispatchError, DispatchObserver, NotificationSender, Outcome, Ports, dispatch_gitlab_webhook,
};
use scarlett_runtime::gitlab::webhook_signal::kind_wire;
use scarlett_runtime::integration_core::Failure;
use scarlett_runtime::integration_core::member_access::GitLabMemberAccess;
use scarlett_runtime::integration_core::session_resolve::{
    ControllerSession, NewSession, SessionController, ThreadRecord,
};
use scarlett_runtime::integration_core::subscription_session::{
    RequestUser, SessionLookup, SessionRow, TenantCredentialPrimer,
};
use scarlett_runtime::memory::org_seed::SessionState;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/dispatch.json");

const GITLAB_REQUIRED: &str = "GitLab integration is required to load webhook subscriptions.";

type Log = Arc<Mutex<Vec<Value>>>;

fn push(log: &Log, event: Value) {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(event);
}

struct Store {
    rows: Vec<Subscription>,
    list_throws: bool,
    retire_throws: bool,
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

struct Members {
    log: Log,
    access: HashMap<String, i64>,
    throws: bool,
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
        if self.throws {
            return Err(Failure("gitlab 503".to_owned()));
        }
        Ok(self.access.get(username).copied())
    }
}

struct Primer;

impl TenantCredentialPrimer for Primer {
    fn prime(&self, _user: &RequestUser) -> Result<(), Failure> {
        Ok(())
    }
}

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
    signal_throws: bool,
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
        if self.signal_throws {
            return Err(Failure("signal rejected".to_owned()));
        }
        Ok(())
    }
}

struct FakeController {
    log: Log,
    threads: Value,
    sessions: Value,
    signal_throws: bool,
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
            signal_throws: self.signal_throws,
        }))
    }

    fn create_session(&self, _session: NewSession<'_>) -> Result<FakeSession, Failure> {
        Err(Failure("createSession not expected".to_owned()))
    }
}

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

struct Observer {
    log: Log,
}

impl DispatchObserver for Observer {
    fn connection_mismatch(&self, subscription: &Subscription) {
        push(
            &self.log,
            json!({ "cb": "connectionMismatch", "id": subscription.id }),
        );
    }
    fn target_skipped(&self, subscription: &Subscription) {
        push(
            &self.log,
            json!({ "cb": "targetSkipped", "id": subscription.id }),
        );
    }
    fn target_error(&self, subscription: &Subscription, error: &Failure) {
        push(
            &self.log,
            json!({ "cb": "targetError", "id": subscription.id, "message": error.0 }),
        );
    }
    fn sender_rejected(&self, notification: &GitLabNotification) {
        push(
            &self.log,
            json!({ "cb": "senderRejected", "kind": kind_wire(notification.kind) }),
        );
    }
    fn warn(&self, message: &str) {
        push(&self.log, json!({ "cb": "warn", "message": message }));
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

fn table_or_default(value: &Value, default: Value) -> Value {
    match value {
        Value::Null => default,
        table => table.clone(),
    }
}

fn parsed_webhook(input: &Value) -> Result<ParsedGitLabWebhook, Box<dyn Error>> {
    Ok(ParsedGitLabWebhook {
        event: str_of(input, "event")?.to_owned(),
        delivery_id: str_of(input, "deliveryId")?.to_owned(),
        instance_host: input["instanceHost"].as_str().map(str::to_owned),
        payload: input["payload"].clone(),
    })
}

fn outcome_json(result: Result<Outcome, DispatchError>) -> Value {
    match result {
        Ok(outcome) => json!({
            "delivered": outcome.delivered,
            "failed": outcome.failed,
            "skipped": outcome.skipped,
            "ignored": outcome.ignored,
        }),
        Err(DispatchError::GitLabRequired) => json!({ "thrown": GITLAB_REQUIRED }),
        Err(DispatchError::Listing(failure)) => json!({ "thrown": failure.0 }),
    }
}

struct Fakes {
    log: Log,
    store: Store,
    members: Members,
    controller: FakeController,
    lookup: FakeLookup,
    observer: Observer,
}

fn build_fakes(input: &Value) -> Result<Fakes, Box<dyn Error>> {
    let rows: Vec<Subscription> = serde_json::from_value(input["rows"].clone())?;
    let access: HashMap<String, i64> = match &input["access"] {
        Value::Null => HashMap::new(),
        value => serde_json::from_value(value.clone())?,
    };
    let log: Log = Log::default();
    Ok(Fakes {
        store: Store {
            rows,
            list_throws: flag(input, "listThrows"),
            retire_throws: flag(input, "retireThrows"),
            log: Arc::clone(&log),
        },
        members: Members {
            log: Arc::clone(&log),
            access,
            throws: flag(input, "accessThrows"),
        },
        controller: FakeController {
            log: Arc::clone(&log),
            threads: table_or_default(
                &input["threads"],
                json!({ "thr-1": { "resourceId": "proj-1" } }),
            ),
            sessions: table_or_default(
                &input["sessions"],
                json!({ "sess-1": { "factoryOrgId": "org_1" } }),
            ),
            signal_throws: flag(input, "signalThrows"),
        },
        lookup: FakeLookup {
            log: Arc::clone(&log),
            rows: table_or_default(&input["sessionRows"], json!({})),
        },
        observer: Observer {
            log: Arc::clone(&log),
        },
        log,
    })
}

fn run_case(case: &Value) -> Result<(), Box<dyn Error>> {
    let input = &case["input"];
    let parsed = parsed_webhook(input)?;
    let source = input["sourceConnectionId"].as_str();
    let fakes = build_fakes(input)?;
    let ports = Ports {
        store: &fakes.store,
        member_access: Arc::new(fakes.members),
        sessions: &fakes.lookup,
        primer: &Primer,
        controller: &fakes.controller,
    };
    let ports = (!flag(input, "noGitlab")).then_some(&ports);

    let actual = outcome_json(dispatch_gitlab_webhook(
        &parsed,
        ports,
        source,
        &fakes.observer,
    ));
    if actual != case["result"] {
        return Err(format!("result {actual} != {}", case["result"]).into());
    }
    let actual_events = Value::Array(
        fakes
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    );
    if actual_events != case["log"] {
        return Err(format!("events {actual_events} != {}", case["log"]).into());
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
