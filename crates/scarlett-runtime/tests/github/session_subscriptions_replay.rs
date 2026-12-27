use std::collections::HashMap;
use std::sync::Mutex;

use scarlett_runtime::github::js::json_number;
use scarlett_runtime::github::session_subscriptions::{
    Connection, Console, Controller, GithubProvider, Installation, ProjectRepository, PullRequest,
    PullRequestView, Repository, SessionInfo, SessionRepositoryUpsert, SessionRequest, SessionRow,
    SourceControlStorage, SubscriptionPorts, SubscriptionSource,
    subscribe_current_session_to_pull_request, unsubscribe_current_session_from_pull_request,
};
use scarlett_runtime::github::subscriptions::{
    SubscribeInput, Subscription, SubscriptionStore, unsubscribe_from_pull_request,
};
use serde_json::{Value, json};

fn js_value(value: &Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, |float| json!(float)),
        Value::Array(items) => Value::Array(items.iter().map(js_value).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), js_value(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn assert_js_eq(actual: &Value, expected: &Value, label: &str) {
    assert_eq!(js_value(actual), js_value(expected), "{label}");
}

struct KickoffGate {
    started: Vec<String>,
    open: bool,
    polls: HashMap<String, usize>,
    expected: usize,
    cap: usize,
}

struct KickoffStore {
    rows: Vec<Subscription>,
    journal: Mutex<Vec<Value>>,
    gate: Mutex<KickoffGate>,
}

impl KickoffStore {
    async fn gated_delete(&self, id: &str) -> Result<(), String> {
        loop {
            enum Step {
                Open,
                Stall,
                Wait,
            }
            let step = {
                let mut gate = self
                    .gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !gate.started.iter().any(|started| started == id) {
                    gate.started.push(id.to_string());
                    self.journal
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(json!({ "event": "start", "id": id }));
                }
                if gate.started.len() >= gate.expected {
                    gate.open = true;
                }
                if gate.open {
                    Step::Open
                } else {
                    let polls = gate.polls.entry(id.to_string()).or_insert(0);
                    *polls += 1;
                    if *polls > gate.cap {
                        Step::Stall
                    } else {
                        Step::Wait
                    }
                }
            };
            match step {
                Step::Open => {
                    self.journal
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(json!({ "event": "done", "id": id }));
                    return Ok(());
                }
                Step::Stall => return Err(format!("stalled:{id}")),
                Step::Wait => tokio::task::yield_now().await,
            }
        }
    }
}

fn gated_input() -> SubscribeInput {
    SubscribeInput {
        org_id: "org-1".to_string(),
        installation_external_id: "42".to_string(),
        project_repository_id: "9".to_string(),
        repository_external_id: "123".to_string(),
        repository_slug: "owner/repo".to_string(),
        change_request_id: "9".to_string(),
        session_id: "s-1".to_string(),
        owner_id: "owner-1".to_string(),
        resource_id: "r-1".to_string(),
        thread_id: "t-1".to_string(),
        source: "test".to_string(),
        subscribed_by_user_id: None,
    }
}

fn gated_row(id: &str, session_id: &str) -> Subscription {
    Subscription {
        id: id.to_string(),
        org_id: "org-1".to_string(),
        target_key: "change-request:42:123:9".to_string(),
        session_id: Some(session_id.to_string()),
        resource_id: "r-1".to_string(),
        thread_id: "t-1".to_string(),
        status: "open".to_string(),
    }
}

fn take_journal(journal: &Mutex<Vec<Value>>) -> Vec<Value> {
    std::mem::take(
        &mut *journal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

#[tokio::test]
async fn gated_unsubscribe_starts_every_same_session_delete_before_any_resolves() {
    let store = KickoffStore {
        rows: vec![
            gated_row("11", "s-1"),
            gated_row("12", "s-1"),
            gated_row("13", "s-1"),
            gated_row("14", "s-2"),
        ],
        journal: Mutex::new(Vec::new()),
        gate: Mutex::new(KickoffGate {
            started: Vec::new(),
            open: false,
            polls: HashMap::new(),
            expected: 3,
            cap: 200,
        }),
    };
    let outcome = unsubscribe_from_pull_request(&gated_input(), &store).await;
    assert!(outcome.is_ok(), "gated kickoff: {outcome:?}");
    let expected = vec![
        json!({ "event": "start", "id": "11" }),
        json!({ "event": "start", "id": "12" }),
        json!({ "event": "start", "id": "13" }),
        json!({ "event": "done", "id": "13" }),
        json!({ "event": "done", "id": "12" }),
        json!({ "event": "done", "id": "11" }),
    ];
    assert_js_eq(
        &Value::Array(take_journal(&store.journal)),
        &Value::Array(expected),
        "gated kickoff journal",
    );
}

struct OrderGate {
    started: Vec<String>,
    polls: HashMap<String, usize>,
    cap: usize,
}

struct OrderStore {
    rows: Vec<Subscription>,
    journal: Mutex<Vec<Value>>,
    gate: Mutex<OrderGate>,
}

fn saw_failed_22(journal: &Mutex<Vec<Value>>) -> bool {
    journal
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("fail")
                && entry.get("id").and_then(Value::as_str) == Some("22")
        })
}

impl OrderStore {
    async fn gated_delete(&self, id: &str) -> Result<(), String> {
        loop {
            enum Step {
                Fail { message: String, event: Value },
                Stall,
                Wait,
            }
            let step = {
                let mut gate = self
                    .gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !gate.started.iter().any(|started| started == id) {
                    gate.started.push(id.to_string());
                    self.journal
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(json!({ "event": "start", "id": id }));
                }
                if id == "22" {
                    Step::Fail {
                        message: "B-22".to_string(),
                        event: json!({ "event": "fail", "id": "22" }),
                    }
                } else if saw_failed_22(&self.journal) {
                    Step::Fail {
                        message: "A-21".to_string(),
                        event: json!({ "event": "fail", "id": "21" }),
                    }
                } else {
                    let polls = gate.polls.entry(id.to_string()).or_insert(0);
                    *polls += 1;
                    if *polls > gate.cap {
                        Step::Stall
                    } else {
                        Step::Wait
                    }
                }
            };
            match step {
                Step::Fail { message, event } => {
                    self.journal
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(event);
                    return Err(message);
                }
                Step::Stall => return Err(format!("stalled:{id}")),
                Step::Wait => tokio::task::yield_now().await,
            }
        }
    }
}

impl SubscriptionStore for KickoffStore {
    type Error = String;

    async fn list_by_target(&self, _target_key: &str) -> Result<Vec<Subscription>, String> {
        Ok(self.rows.clone())
    }

    async fn create(&self, _fields: Value) -> Result<Subscription, String> {
        Err("create".to_string())
    }

    async fn update_status(&self, _id: &str, _status: &str) -> Result<(), String> {
        Err("update_status".to_string())
    }

    async fn delete(&self, id: &str) -> Result<(), String> {
        self.gated_delete(id).await
    }
}

impl SubscriptionStore for OrderStore {
    type Error = String;

    async fn list_by_target(&self, _target_key: &str) -> Result<Vec<Subscription>, String> {
        Ok(self.rows.clone())
    }

    async fn create(&self, _fields: Value) -> Result<Subscription, String> {
        Err("create".to_string())
    }

    async fn update_status(&self, _id: &str, _status: &str) -> Result<(), String> {
        Err("update_status".to_string())
    }

    async fn delete(&self, id: &str) -> Result<(), String> {
        self.gated_delete(id).await
    }
}

#[tokio::test]
async fn gated_unsubscribe_returns_first_completed_failure_after_draining() {
    let store = OrderStore {
        rows: vec![gated_row("21", "s-1"), gated_row("22", "s-1")],
        journal: Mutex::new(Vec::new()),
        gate: Mutex::new(OrderGate {
            started: Vec::new(),
            polls: HashMap::new(),
            cap: 200,
        }),
    };
    let outcome = unsubscribe_from_pull_request(&gated_input(), &store).await;
    assert_eq!(
        outcome,
        Err("B-22".to_owned()),
        "the first completed failure must win over the delayed earlier-index failure"
    );
    let expected = vec![
        json!({ "event": "start", "id": "21" }),
        json!({ "event": "start", "id": "22" }),
        json!({ "event": "fail", "id": "22" }),
        json!({ "event": "fail", "id": "21" }),
    ];
    assert_js_eq(
        &Value::Array(take_journal(&store.journal)),
        &Value::Array(expected),
        "gated ordering journal",
    );
}

#[derive(Debug)]
struct WokenStore {
    rows: Vec<Subscription>,
    journal: Mutex<Vec<Value>>,
    receiver: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

impl WokenStore {
    async fn woken_delete(&self, id: &str) -> Result<(), String> {
        self.journal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(json!({ "event": "start", "id": id }));
        let receiver = self
            .receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| format!("receiver missing:{id}"))?;
        receiver
            .await
            .map_err(|error| format!("wake:{id}:{error}"))?;
        self.journal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(json!({ "event": "done", "id": id }));
        Ok(())
    }
}

impl SubscriptionStore for WokenStore {
    type Error = String;

    async fn list_by_target(&self, _target_key: &str) -> Result<Vec<Subscription>, String> {
        Ok(self.rows.clone())
    }

    async fn create(&self, _fields: Value) -> Result<Subscription, String> {
        Err("create".to_string())
    }

    async fn update_status(&self, _id: &str, _status: &str) -> Result<(), String> {
        Err("update_status".to_string())
    }

    async fn delete(&self, id: &str) -> Result<(), String> {
        self.woken_delete(id).await
    }
}

#[tokio::test]
async fn gated_unsubscribe_wakes_pending_delete_from_external_task() {
    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
    let store = WokenStore {
        rows: vec![gated_row("31", "s-1")],
        journal: Mutex::new(Vec::new()),
        receiver: Mutex::new(Some(receiver)),
    };
    tokio::spawn(async move {
        let _ = sender.send(());
    });
    let outcome = unsubscribe_from_pull_request(&gated_input(), &store).await;
    assert!(outcome.is_ok(), "woken delete must succeed: {outcome:?}");
    let expected = vec![
        json!({ "event": "start", "id": "31" }),
        json!({ "event": "done", "id": "31" }),
    ];
    assert_js_eq(
        &Value::Array(take_journal(&store.journal)),
        &Value::Array(expected),
        "woken delete journal",
    );
}
