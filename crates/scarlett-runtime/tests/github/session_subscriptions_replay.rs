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

const FIXTURE: &str = include_str!("fixtures/session_subscriptions_capture.json");

type TestResult = Result<(), String>;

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

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn opt_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn session_row(value: &Value) -> SessionRow {
    SessionRow {
        org_id: text(value, "orgId"),
        factory_project_id: opt_text(value, "factoryProjectId"),
        project_repository_id: opt_text(value, "projectRepositoryId"),
        session_id: text(value, "sessionId"),
        branch: opt_text(value, "branch"),
    }
}

fn connection(value: &Value) -> Connection {
    Connection {
        id: text(value, "id"),
        integration_id: text(value, "integrationId"),
        installation_id: text(value, "installationId"),
        factory_project_id: text(value, "factoryProjectId"),
    }
}

fn project_repository(value: &Value) -> ProjectRepository {
    ProjectRepository {
        id: text(value, "id"),
        connection_id: text(value, "connectionId"),
        repository_id: text(value, "repositoryId"),
        in_environment: value
            .get("inEnvironment")
            .and_then(Value::as_bool)
            .unwrap_or_default(),
        position: value
            .get("position")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        created_at_ms: value
            .get("createdAtMs")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    }
}

fn repository(value: &Value) -> Repository {
    Repository {
        id: text(value, "id"),
        external_id: text(value, "externalId"),
        slug: text(value, "slug"),
    }
}

fn installation(value: &Value) -> Installation {
    Installation {
        id: text(value, "id"),
        external_id: text(value, "externalId"),
    }
}

fn subscription(value: &Value) -> Subscription {
    Subscription {
        id: text(value, "id"),
        org_id: text(value, "orgId"),
        target_key: text(value, "targetKey"),
        session_id: opt_text(value, "sessionId"),
        resource_id: text(value, "resourceId"),
        thread_id: text(value, "threadId"),
        status: text(value, "status"),
    }
}

struct Fake<'a> {
    world: &'a Value,
    log: Mutex<Vec<Value>>,
    warns: Mutex<Vec<Value>>,
}

impl Fake<'_> {
    fn record(&self, op: &str, args: Vec<Value>) -> Result<(), String> {
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(json!({ "op": op, "args": args }));
        let fail = &self.world["fail"];
        if fail.get("op").and_then(Value::as_str) == Some(op) {
            return Err(text(fail, "message"));
        }
        Ok(())
    }

    fn table(&self, name: &str) -> Vec<Value> {
        self.world.get(name).map_or_else(Vec::new, |value| {
            if let Some(entries) = value.as_object() {
                entries.values().cloned().collect()
            } else if let Some(entries) = value.as_array() {
                entries.clone()
            } else {
                Vec::new()
            }
        })
    }
}

impl SourceControlStorage for Fake<'_> {
    type Error = String;

    fn integration_id(&self) -> &'static str {
        "github"
    }

    async fn session(&self, session_id: &str) -> Result<Option<SessionRow>, String> {
        self.record("sessions.getBySessionId", vec![json!(session_id)])?;
        Ok(self
            .world
            .get("sessions")
            .and_then(|sessions| sessions.get(session_id))
            .map(session_row))
    }

    async fn connections_list(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<Connection>, String> {
        self.record(
            "connections.list",
            vec![json!({ "orgId": org_id, "factoryProjectId": factory_project_id })],
        )?;
        Ok(self
            .table("connections")
            .into_iter()
            .filter(|value| {
                value.get("factoryProjectId").and_then(Value::as_str) == Some(factory_project_id)
            })
            .map(|value| connection(&value))
            .collect())
    }

    async fn connections_get(&self, org_id: &str, id: &str) -> Result<Option<Connection>, String> {
        self.record(
            "connections.get",
            vec![json!({ "orgId": org_id, "id": id })],
        )?;
        Ok(self
            .world
            .get("connections")
            .and_then(|connections| connections.get(id))
            .map(connection))
    }

    async fn project_repositories_list_by_project(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<ProjectRepository>, String> {
        self.record(
            "projectRepositories.listByProject",
            vec![json!({ "orgId": org_id, "factoryProjectId": factory_project_id })],
        )?;
        Ok(self
            .table("projectRepositories")
            .into_iter()
            .filter(|value| {
                value.get("factoryProjectId").and_then(Value::as_str) == Some(factory_project_id)
            })
            .map(|value| project_repository(&value))
            .collect())
    }

    async fn project_repositories_get(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<ProjectRepository>, String> {
        self.record(
            "projectRepositories.get",
            vec![json!({ "orgId": org_id, "id": id })],
        )?;
        Ok(self
            .world
            .get("projectRepositories")
            .and_then(|links| links.get(id))
            .map(project_repository))
    }

    async fn repository(&self, org_id: &str, id: &str) -> Result<Option<Repository>, String> {
        self.record(
            "repositories.get",
            vec![json!({ "orgId": org_id, "id": id })],
        )?;
        Ok(self
            .world
            .get("repositories")
            .and_then(|repositories| repositories.get(id))
            .map(repository))
    }

    async fn installation(&self, org_id: &str, id: &str) -> Result<Option<Installation>, String> {
        self.record(
            "installations.get",
            vec![json!({ "orgId": org_id, "id": id })],
        )?;
        Ok(self
            .world
            .get("installations")
            .and_then(|installations| installations.get(id))
            .map(installation))
    }

    async fn session_repositories_upsert(
        &self,
        upsert: SessionRepositoryUpsert,
    ) -> Result<(), String> {
        self.record(
            "sessionRepositories.upsert",
            vec![json!({
                "sessionId": upsert.session_id,
                "projectRepositoryId": upsert.project_repository_id,
                "changeRequestId": upsert.change_request_id,
                "changeRequestUrl": upsert.change_request_url,
                "fallbackBranch": upsert.fallback_branch,
            })],
        )
    }
}

impl GithubProvider for Fake<'_> {
    type Error = String;

    async fn pulls_get(
        &self,
        installation_external_id: f64,
        owner: &str,
        repo: &str,
        pull_number: f64,
    ) -> Result<PullRequestView, String> {
        self.record(
            "getInstallationOctokit",
            vec![json_number(installation_external_id)],
        )?;
        self.record(
            "pulls.get",
            vec![json!({ "owner": owner, "repo": repo, "pull_number": json_number(pull_number) })],
        )?;
        let pull_request = &self.world["pullRequest"];
        Ok(PullRequestView {
            base_repo_id: pull_request
                .get("baseRepoId")
                .cloned()
                .unwrap_or(Value::Null),
            head_ref: text(pull_request, "headRef"),
        })
    }
}

impl SubscriptionStore for Fake<'_> {
    type Error = String;

    async fn list_by_target(&self, target_key: &str) -> Result<Vec<Subscription>, String> {
        self.record("listByTarget", vec![json!(target_key)])?;
        Ok(self
            .table("rows")
            .into_iter()
            .filter(|value| value.get("targetKey").and_then(Value::as_str) == Some(target_key))
            .map(|value| subscription(&value))
            .collect())
    }

    async fn create(&self, fields: Value) -> Result<Subscription, String> {
        self.record("create", vec![fields.clone()])?;
        Ok(Subscription {
            id: "created-1".to_owned(),
            org_id: text(&fields, "orgId"),
            target_key: text(&fields, "targetKey"),
            session_id: opt_text(&fields, "sessionId"),
            resource_id: text(&fields, "resourceId"),
            thread_id: text(&fields, "threadId"),
            status: text(&fields, "status"),
        })
    }

    async fn update_status(&self, id: &str, status: &str) -> Result<(), String> {
        self.record("updateStatus", vec![json!(id), json!(status)])
    }

    async fn delete(&self, id: &str) -> Result<(), String> {
        self.record("delete", vec![json!(id)])
    }
}

impl Console for Fake<'_> {
    fn warn(&self, message: &str, data: Value) {
        self.warns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(json!({ "message": message, "data": data }));
    }
}

fn session_request(case: &Value) -> SessionRequest {
    let session = &case["session"];
    let controller = session
        .get("controller")
        .filter(|value| !value.is_null())
        .map(|controller| Controller {
            thread_id: opt_text(controller, "threadId"),
            factory_project_id: opt_text(controller, "factoryProjectId"),
            session_id: text(controller, "sessionId"),
            session: SessionInfo {
                id: text(&controller["session"], "id"),
                owner_id: text(&controller["session"], "ownerId"),
            },
        });
    SessionRequest {
        org_id: opt_text(session, "orgId"),
        user_id: opt_text(session, "userId"),
        controller,
    }
}

fn pull_request(case: &Value) -> PullRequest {
    match &case["input"]["pullRequest"] {
        Value::Number(number) => PullRequest::Number(number.as_f64().unwrap_or(f64::NAN)),
        _ => PullRequest::Text(
            case["input"]["pullRequest"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        ),
    }
}

fn subscription_source(case: &Value) -> SubscriptionSource {
    match case["input"]["source"].as_str() {
        Some("auto-gh-pr-create") => SubscriptionSource::AutoGithubPrCreate,
        _ => SubscriptionSource::ExplicitTool,
    }
}

async fn run_case(case: &Value) -> TestResult {
    let name = text(case, "name");
    let fake = Fake {
        world: &case["world"],
        log: Mutex::new(Vec::new()),
        warns: Mutex::new(Vec::new()),
    };
    let request = session_request(case);
    let pull_request = pull_request(case);
    let ports = SubscriptionPorts {
        source_control: &fake,
        provider: &fake,
        store: &fake,
        console: &fake,
    };
    let outcome = if case["op"].as_str() == Some("subscribe") {
        subscribe_current_session_to_pull_request(
            &request,
            &pull_request,
            subscription_source(case),
            &ports,
        )
        .await
        .map(|value| value.map_or(Value::Null, json_number))
    } else {
        unsubscribe_current_session_from_pull_request(&request, &pull_request, &ports)
            .await
            .map(json_number)
    };
    let expected = &case["result"];
    match expected["kind"].as_str() {
        Some("value") => {
            let actual = outcome.map_err(|error| format!("{name}: {error}"))?;
            assert_js_eq(&actual, &expected["value"], &format!("{name}: result"));
        }
        Some("undefined") => {
            let actual = outcome.map_err(|error| format!("{name}: {error}"))?;
            assert!(
                actual.is_null(),
                "{name}: expected the automatic no-op, got {actual}"
            );
        }
        Some("error") => {
            let actual = outcome
                .as_ref()
                .err()
                .map(|error| error.to_string())
                .unwrap_or_else(|| format!("{name}: expected the thrown refusal, got Ok"));
            assert_eq!(actual, text(expected, "message"), "{name}: refusal message");
        }
        other => {
            return Err(format!("{name}: unknown result kind {other:?}"));
        }
    }
    let actual_calls: Vec<Value> = std::mem::take(
        &mut *fake
            .log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let expected_calls = case["calls"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        actual_calls.len(),
        expected_calls.len(),
        "{name}: call journal length"
    );
    for (actual, expected_call) in actual_calls.iter().zip(&expected_calls) {
        assert_js_eq(actual, expected_call, &format!("{name}: call"));
    }
    let actual_warns: Vec<Value> = std::mem::take(
        &mut *fake
            .warns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let expected_warns = case["warns"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        actual_warns.len(),
        expected_warns.len(),
        "{name}: warn count"
    );
    for (actual, expected_warn) in actual_warns.iter().zip(&expected_warns) {
        assert_js_eq(actual, expected_warn, &format!("{name}: warn"));
    }
    Ok(())
}

#[test]
fn replays_captured_session_subscriptions() -> TestResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|error| format!("runtime: {error}"))?;
    let cases: Vec<Value> =
        serde_json::from_str(FIXTURE).map_err(|error| format!("fixture parse: {error}"))?;
    assert_eq!(cases.len(), 47, "fixture case count");
    let failures: Vec<TestResult> = cases
        .iter()
        .map(|case| runtime.block_on(run_case(case)))
        .collect();
    let errors: Vec<String> = failures
        .iter()
        .filter_map(|result| result.as_ref().err().cloned())
        .collect();
    assert!(
        errors.is_empty(),
        "{} of {} case(s) diverged from the original:\n{}",
        errors.len(),
        cases.len(),
        errors.join("\n")
    );
    Ok(())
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
