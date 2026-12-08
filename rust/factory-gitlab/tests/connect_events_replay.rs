//! Replays every case of `fixtures/connect_events.json`, captured from the
//! original `handleGitLabConnectEvent` (see `rust/MAP.md`, "factory-gitlab
//! capture method").
//!
//! The real handler under test is `connect_events::handle_gitlab_connect_event`.
//! The processor is a fake that records each delivery the handler forwards
//! (`event`, `deliveryId`, `payload`, `sourceConnectionId`), optionally journals
//! one subscription target error, throws, or returns a fixed status/body. The
//! unverified drop counter is a closure; platform logs are captured by a
//! `PlatformLog` impl that renders through `write_platform_log`, byte-for-byte
//! the original's `writePlatformLog`. No live requests and no auth bypass: the
//! handler never touches GitLab itself.
//!
//! The capture silenced nothing, so every `logPlatformWarn` / `logPlatformInfo`
//! line is compared, including the deterministic `platform:<connectionId>:
//! <dedupeKey>` delivery id across two different events.

use std::cell::RefCell;
use std::error::Error;

use factory_gitlab::connect_events::{
    ConnectEventDelivery, ConnectEventDependencies, GitLabWebhookProcessor, PlatformLog,
    handle_gitlab_connect_event, write_platform_log,
};
use factory_gitlab::subscriptions::{GitLabId, Subscription, SubscriptionData, SubscriptionFields};
use factory_gitlab::webhook::{ProcessOptions, ProcessedWebhook};
use factory_integration_core::Failure;
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/connect_events.json");

/// The JS `processGitLabWebhook` default body when a case omits it.
fn default_process_returns() -> Value {
    json!({ "status": 202, "body": { "ok": true } })
}

fn str_of(input: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    input[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{key} is not a string").into())
}

/// Borrowed-string variant: the delivery fields are `&str` views into the
/// fixture, which outlives the handler call.
fn str_ref<'v>(input: &'v Value, key: &str) -> Result<&'v str, Box<dyn Error>> {
    input[key]
        .as_str()
        .ok_or_else(|| format!("{key} is not a string").into())
}

/// One subscription target failure the fake processor journals.
#[derive(Clone)]
struct TargetErrorConfig {
    subscription_id: String,
    thread_id: String,
    error_message: String,
}

fn parse_target_error(value: &Value) -> Result<TargetErrorConfig, Box<dyn Error>> {
    Ok(TargetErrorConfig {
        subscription_id: str_of(&value["subscription"], "id")?,
        thread_id: str_of(&value["subscription"], "threadId")?,
        error_message: str_of(&value["error"], "message")?,
    })
}

/// Builds the subscription the journal reads. The journal reads only `id` and
/// `threadId`, so the remaining fields take inert defaults.
fn build_subscription(subscription_id: &str, thread_id: &str) -> Subscription {
    Subscription {
        id: subscription_id.to_owned(),
        fields: SubscriptionFields {
            org_id: String::new(),
            target_key: String::new(),
            session_id: None,
            resource_id: String::new(),
            thread_id: thread_id.to_owned(),
            status: String::new(),
            data: SubscriptionData {
                host: String::new(),
                project_id: GitLabId::Number(0),
                project_path: String::new(),
                project_repository_id: String::new(),
                installation_external_id: String::new(),
                change_request_id: GitLabId::Number(0),
                owner_id: String::new(),
                source: String::new(),
                subscribed_by_user_id: None,
            },
        },
    }
}

/// The fake processor: records each delivery in capture order, journals the
/// case's target error, throws the case's message, or returns the case's
/// status/body.
struct FakeProcessor {
    calls: Vec<Value>,
    target_error: Option<TargetErrorConfig>,
    throws: Option<String>,
    process_returns: Value,
}

impl GitLabWebhookProcessor for FakeProcessor {
    type Error = String;

    fn process(
        &mut self,
        parsed: &ParsedGitLabWebhook,
        options: &mut ProcessOptions,
    ) -> Result<ProcessedWebhook, String> {
        self.calls.push(json!({
            "event": parsed.event,
            "deliveryId": parsed.delivery_id,
            "payload": parsed.payload,
            "sourceConnectionId": options.source_connection_id,
        }));
        if let Some(target) = &self.target_error {
            let subscription = build_subscription(&target.subscription_id, &target.thread_id);
            options
                .on_target_error
                .journal(&subscription, &Failure(target.error_message.clone()));
        }
        if let Some(message) = &self.throws {
            return Err(message.clone());
        }
        Ok(ProcessedWebhook {
            status: self.process_returns["status"].as_u64().unwrap_or(202) as u16,
            body: self.process_returns["body"].clone(),
        })
    }
}

/// Captures platform log lines exactly as `writePlatformLog` renders them. The
/// trait methods take `&self`, so the lines live behind a `RefCell`.
struct CaptureLog {
    lines: RefCell<Vec<String>>,
}

impl PlatformLog for CaptureLog {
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

/// Runs one case against a fresh fake world and returns the observed
/// `{ name, processorCalls, logs, droppedCount, errors }`.
fn run_case(case: &Value) -> Result<Value, Box<dyn Error>> {
    let name = str_of(case, "name")?;
    let input = case
        .get("input")
        .ok_or_else(|| "missing input".to_owned())?;
    let has_counter = input
        .get("hasCounter")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let events = input["events"]
        .as_array()
        .ok_or_else(|| "input.events is not an array".to_owned())?;

    let target_error = input
        .get("targetError")
        .map(parse_target_error)
        .transpose()?;
    let throws = input
        .get("throws")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let process_returns = input
        .get("processReturns")
        .cloned()
        .unwrap_or_else(default_process_returns);

    let mut dropped = 0u32;
    let mut processor_calls: Vec<Value> = Vec::new();
    let mut logs: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for event in events {
        let delivery = ConnectEventDelivery {
            connection_id: str_ref(event, "connectionId")?,
            dedupe_key: str_ref(event, "dedupeKey")?,
            unverified: event["unverified"].as_bool().unwrap_or(false),
            id: str_ref(event, "id")?,
            event_type: str_ref(event, "eventType")?,
            payload: event["payload"].clone(),
        };

        let mut processor = FakeProcessor {
            calls: Vec::new(),
            target_error: target_error.clone(),
            throws: throws.clone(),
            process_returns: process_returns.clone(),
        };
        let mut log = CaptureLog {
            lines: RefCell::new(Vec::new()),
        };

        // The counter lives in an inner scope so its borrow of `dropped` (and
        // the mutable borrows of `processor` and `log`) end before the results
        // are read, mirroring the original's per-delivery `deps` object.
        let result = {
            let mut counter = || dropped += 1;
            let mut dependencies = ConnectEventDependencies {
                processor: &mut processor,
                log: &mut log,
                on_unverified_dropped: if has_counter {
                    Some(&mut counter)
                } else {
                    None
                },
            };
            handle_gitlab_connect_event(&delivery, &mut dependencies)
        };

        match result {
            Ok(()) => {}
            Err(error) => errors.push(error),
        }
        processor_calls.append(&mut processor.calls);
        logs.append(&mut std::mem::take(&mut *log.lines.borrow_mut()));
    }

    Ok(json!({
        "name": name,
        "processorCalls": processor_calls,
        "logs": logs,
        "droppedCount": dropped,
        "errors": errors,
    }))
}

/// Sorts object keys at every depth so a comparison is key-order insensitive;
/// array order and scalar values are preserved.
fn normalize(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .iter()
                .map(|(key, item)| (key.clone(), normalize(item)))
                .collect();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            Value::Object(entries.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
        other => other.clone(),
    }
}

#[test]
fn connect_events_match_original_capture() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    for case in &cases {
        let name = str_of(case, "name")?;
        let actual = run_case(case)?;
        let expected = json!({
            "name": name,
            "processorCalls": case["processorCalls"],
            "logs": case["logs"],
            "droppedCount": case["droppedCount"],
            "errors": case["errors"],
        });
        if normalize(&actual) != normalize(&expected) {
            return Err(format!(
                "{name}: actual {} != expected {}",
                normalize(&actual),
                normalize(&expected)
            )
            .into());
        }
    }
    Ok(())
}
