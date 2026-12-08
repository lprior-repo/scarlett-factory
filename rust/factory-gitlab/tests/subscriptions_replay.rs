//! Replays `fixtures/subscriptions.json`, captured from the original
//! `subscriptions.js` against a recording storage stub (see `rust/MAP.md`,
//! "factory-gitlab capture method").

use std::error::Error;
use std::pin::pin;
use std::sync::{Mutex, PoisonError};
use std::task::{Context, Poll, Waker};

use factory_gitlab::subscriptions::{
    GitLabId, MergeRequestRef, RetireAllInput, SessionKey, SubscribeInput, Subscription,
    SubscriptionFields, SubscriptionStore, TargetScope, ThreadScope,
    list_merge_request_subscriptions, list_merge_request_subscriptions_for_thread,
    list_merge_request_subscriptions_for_webhook, merge_request_target_key, merge_request_url,
    normalize_subscription_host, retire_merge_request_subscription,
    retire_merge_request_subscriptions, subscribe_to_merge_request, unsubscribe_from_merge_request,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/subscriptions.json");

/// Store calls as `(method, args)`, in the order the original issued them.
type CallLog = Vec<(String, Vec<Value>)>;
/// Observed outcome: a JSON value, or the store's error message.
type Reply = Result<Value, String>;

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    op: String,
    input: Value,
    rows: Vec<Subscription>,
    extra: Option<Extra>,
    outcome: Outcome,
    calls: Vec<Call>,
}

#[derive(Deserialize)]
struct Extra {
    fail: Option<String>,
    options: Option<WebhookOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebhookOptions {
    include_terminal: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Outcome {
    Undefined,
    Value { value: Value },
    Error { message: String },
}

#[derive(Deserialize)]
struct Call {
    method: String,
    args: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UrlInput {
    host: String,
    project_path: String,
    change_request_id: GitLabId,
}

#[derive(Deserialize)]
struct HostInput {
    host: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetireOneInput {
    id: String,
    status: String,
}

/// Recording stub. Logs each call, filters rows the way the original stub
/// does, and fails the named method with `"<method> failed"`.
struct RecordingStore {
    rows: Vec<Subscription>,
    fail: Option<String>,
    calls: Mutex<CallLog>,
}

impl RecordingStore {
    fn record(&self, method: &str, args: Vec<Value>) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((method.to_owned(), args));
        if self.fail.as_deref() == Some(method) {
            return Err(format!("{method} failed"));
        }
        Ok(())
    }
}

impl SubscriptionStore for RecordingStore {
    type Error = String;

    async fn list_by_target(&self, target_key: &str) -> Result<Vec<Subscription>, String> {
        self.record("listByTarget", vec![json!(target_key)])?;
        Ok(self
            .rows
            .iter()
            .filter(|row| row.fields.target_key == target_key)
            .cloned()
            .collect())
    }

    async fn list_by_session(
        &self,
        session_id: Option<&str>,
    ) -> Result<Vec<Subscription>, String> {
        self.record("listBySession", vec![json!(session_id)])?;
        Ok(self
            .rows
            .iter()
            .filter(|row| row.fields.session_id.as_deref() == session_id)
            .cloned()
            .collect())
    }

    async fn list_by_thread(
        &self,
        resource_id: &str,
        thread_id: &str,
    ) -> Result<Vec<Subscription>, String> {
        self.record("listByThread", vec![json!(resource_id), json!(thread_id)])?;
        Ok(self
            .rows
            .iter()
            .filter(|row| {
                row.fields.resource_id == resource_id && row.fields.thread_id == thread_id
            })
            .cloned()
            .collect())
    }

    async fn create(&self, fields: SubscriptionFields) -> Result<Subscription, String> {
        self.record(
            "create",
            vec![serde_json::to_value(&fields).map_err(|e| e.to_string())?],
        )?;
        Ok(Subscription {
            id: "created-1".to_owned(),
            fields,
        })
    }

    async fn update_status(&self, id: &str, status: &str) -> Result<(), String> {
        self.record("updateStatus", vec![json!(id), json!(status)])
    }

    async fn delete(&self, id: &str) -> Result<(), String> {
        self.record("delete", vec![json!(id)])
    }
}

fn json_of<T: Serialize>(result: Result<T, String>) -> Reply {
    result.and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string()))
}

fn unit(result: Result<(), String>) -> Reply {
    result.map(|()| Value::Null)
}

fn str_field<'a>(input: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    input[key]
        .as_str()
        .ok_or_else(|| format!("fixture field {key} is not a string").into())
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

/// Dispatches one case to the port and returns its outcome and store calls.
fn run(case: &Case) -> Result<(Reply, CallLog), Box<dyn Error>> {
    let store = RecordingStore {
        rows: case.rows.clone(),
        fail: case.extra.as_ref().and_then(|e| e.fail.clone()),
        calls: Mutex::new(Vec::new()),
    };
    let reply = match run_write(case, &store)? {
        Some(reply) => reply,
        None => run_read(case, &store)?.ok_or_else(|| format!("unknown op {}", case.op))?,
    };
    Ok((reply, store.calls.into_inner().unwrap_or_else(PoisonError::into_inner)))
}

/// Operations that change the store. `Ok(None)` for any other op.
fn run_write(case: &Case, store: &RecordingStore) -> Result<Option<Reply>, Box<dyn Error>> {
    let input = &case.input;
    Ok(Some(match case.op.as_str() {
        "subscribe" => {
            let input: SubscribeInput = serde_json::from_value(input.clone())?;
            json_of(block_on(subscribe_to_merge_request(&input, store)))
        }
        "unsubscribe" => {
            let session: SessionKey = serde_json::from_value(input.clone())?;
            let mr: MergeRequestRef = serde_json::from_value(input.clone())?;
            unit(block_on(unsubscribe_from_merge_request(&session, &mr, store)))
        }
        "retireOne" => {
            let input: RetireOneInput = serde_json::from_value(input.clone())?;
            unit(block_on(retire_merge_request_subscription(
                &input.id,
                &input.status,
                store,
            )))
        }
        "retireAll" => {
            let input: RetireAllInput = serde_json::from_value(input.clone())?;
            unit(block_on(retire_merge_request_subscriptions(&input, store)))
        }
        _ => return Ok(None),
    }))
}

/// Operations that read the store or pure helpers. `Ok(None)` for any other op.
fn run_read(case: &Case, store: &RecordingStore) -> Result<Option<Reply>, Box<dyn Error>> {
    let input = &case.input;
    Ok(Some(match case.op.as_str() {
        "listForThread" => {
            let org_id = str_field(input, "orgId")?.to_owned();
            let thread_id = str_field(input, "threadId")?.to_owned();
            // The original branches on whether the `sessionId` key is present.
            let scope = if input.get("sessionId").is_some() {
                ThreadScope::BySession {
                    org_id,
                    session_id: input["sessionId"].as_str().map(str::to_owned),
                    thread_id,
                }
            } else {
                ThreadScope::ByResource {
                    org_id,
                    resource_id: str_field(input, "resourceId")?.to_owned(),
                    thread_id,
                }
            };
            json_of(block_on(list_merge_request_subscriptions_for_thread(&scope, store)))
        }
        "listSubscriptions" => {
            let scope: TargetScope = serde_json::from_value(input.clone())?;
            json_of(block_on(list_merge_request_subscriptions(&scope, store)))
        }
        "listForWebhook" => {
            let mr: MergeRequestRef = serde_json::from_value(input.clone())?;
            let include_terminal = case
                .extra
                .as_ref()
                .and_then(|e| e.options.as_ref())
                .is_some_and(|o| o.include_terminal);
            json_of(block_on(list_merge_request_subscriptions_for_webhook(
                &mr,
                include_terminal,
                store,
            )))
        }
        "targetKey" => {
            let mr: MergeRequestRef = serde_json::from_value(input.clone())?;
            Ok(json!(merge_request_target_key(&mr)))
        }
        "url" => {
            let input: UrlInput = serde_json::from_value(input.clone())?;
            Ok(json!(merge_request_url(
                &input.host,
                &input.project_path,
                &input.change_request_id
            )))
        }
        "normalizeHost" => {
            let input: HostInput = serde_json::from_value(input.clone())?;
            Ok(json!(normalize_subscription_host(&input.host)))
        }
        _ => return Ok(None),
    }))
}

#[test]
fn subscriptions_match_original_capture() -> Result<(), Box<dyn Error>> {
    let fixture: Fixture = serde_json::from_str(FIXTURE)?;
    for case in &fixture.cases {
        let (reply, calls) = run(case)?;
        match (&case.outcome, &reply) {
            (Outcome::Undefined, Ok(Value::Null)) => {}
            (Outcome::Value { value }, Ok(actual)) => {
                assert_eq!(actual, value, "{}: outcome", case.name);
            }
            (Outcome::Error { message }, Err(actual)) => {
                assert_eq!(actual, message, "{}: error", case.name);
            }
            _ => return Err(format!("{}: outcome mismatch: {reply:?}", case.name).into()),
        }
        let expected: CallLog = case
            .calls
            .iter()
            .map(|call| (call.method.clone(), call.args.clone()))
            .collect();
        assert_eq!(calls, expected, "{}: store calls", case.name);
    }
    Ok(())
}
