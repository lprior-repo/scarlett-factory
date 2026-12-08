//! Replays the installed Linear Connect event export using recorded inputs and fake ports.
//! No Factory runtime, Linear client, or network endpoint is mounted by this test.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::task::{Context, Poll, Waker};

use factory_linear::connect_events::{
    ConnectEventDelivery, ConnectEventIssue, ConnectEventPorts, ConnectionWorkspace,
    FactoryProject, RecentKeys, SharedExternalSource, SharedWorkItem, handle_linear_connect_event,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/connect-events.json");

struct FakePorts {
    input: Value,
    current_event: usize,
    calls: Vec<Value>,
    logs: Vec<String>,
    dropped_count: usize,
    fired_failures: HashSet<usize>,
}

impl FakePorts {
    fn new(input: Value) -> Self {
        Self {
            input,
            current_event: 0,
            calls: Vec::new(),
            logs: Vec::new(),
            dropped_count: 0,
            fired_failures: HashSet::new(),
        }
    }

    fn setup(&self) -> Option<&Value> {
        self.input.get("setup")
    }

    fn fail(&mut self, operation: &str, project_id: Option<&str>) -> Result<(), String> {
        let matching = self
            .setup()
            .and_then(|setup| setup.get("failures"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .find_map(|(index, failure)| {
                let event_index = failure.get("eventIndex").and_then(Value::as_u64);
                let failure_project = failure.get("projectId").and_then(Value::as_str);
                let same_operation = text(failure, "operation") == Some(operation);
                let same_project = failure_project == project_id;
                (event_index == u64::try_from(self.current_event).ok()
                    && same_operation
                    && same_project
                    && !self.fired_failures.contains(&index))
                .then_some(index)
            });
        let Some(index) = matching else {
            return Ok(());
        };
        self.fired_failures.insert(index);
        let message = self
            .setup()
            .and_then(|setup| setup.get("failures"))
            .and_then(Value::as_array)
            .and_then(|failures| failures.get(index))
            .and_then(|failure| failure.get("message"))
            .and_then(Value::as_str);
        match message {
            Some(message) => Err(message.to_owned()),
            None => Err("failure fixture is missing its message".to_owned()),
        }
    }
}

impl ConnectEventPorts for FakePorts {
    type Error = String;

    async fn connection_workspace(
        &mut self,
        connection_id: &str,
    ) -> Result<Option<ConnectionWorkspace>, Self::Error> {
        self.calls
            .push(json!({ "name": "connectionWorkspace", "args": [connection_id] }));
        self.fail("connectionWorkspace", None)?;
        let workspace = self
            .setup()
            .and_then(|setup| setup.get("workspace"))
            .ok_or_else(|| "workspace fixture is missing".to_owned())?;
        if workspace.is_null() {
            return Ok(None);
        }
        Ok(Some(ConnectionWorkspace {
            linear_workspace_id: required_text(workspace, "linearWorkspaceId")?.to_owned(),
            resource_id: text(workspace, "resourceId").map(str::to_owned),
        }))
    }

    async fn list_projects(&mut self) -> Result<Vec<FactoryProject>, Self::Error> {
        self.calls
            .push(json!({ "name": "projects.listAll", "args": [] }));
        self.fail("listAll", None)?;
        self.setup()
            .and_then(|setup| setup.get("projects"))
            .and_then(Value::as_array)
            .ok_or_else(|| "projects fixture is missing".to_owned())?
            .iter()
            .map(|project| {
                Ok(FactoryProject {
                    id: required_text(project, "id")?.to_owned(),
                    org_id: required_text(project, "orgId")?.to_owned(),
                })
            })
            .collect()
    }

    async fn copy_legacy_cards(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        source_key: &str,
    ) -> Result<(), Self::Error> {
        self.calls.push(json!({
            "name": "workItems.copyLegacyCards",
            "args": {
                "orgId": org_id,
                "factoryProjectId": factory_project_id,
                "sources": [{
                    "integrationId": "linear",
                    "type": "issue",
                    "externalId": source_key,
                }],
            },
        }));
        self.fail("copyLegacyCards", Some(factory_project_id))
    }

    async fn list_shared(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<SharedWorkItem>, Self::Error> {
        self.calls.push(json!({
            "name": "workItems.listShared",
            "args": { "orgId": org_id, "factoryProjectId": factory_project_id },
        }));
        self.fail("listShared", Some(factory_project_id))?;
        let items = self
            .setup()
            .and_then(|setup| setup.get("itemsByProject"))
            .and_then(|items| items.get(factory_project_id))
            .and_then(Value::as_array);
        Ok(items.map_or_else(Vec::new, |items| {
            items.iter().map(shared_work_item).collect()
        }))
    }

    async fn ingest(
        &mut self,
        org_id: &str,
        user_id: &str,
        factory_project_id: &str,
        issue: &ConnectEventIssue,
    ) -> Result<(), Self::Error> {
        self.calls.push(json!({
            "name": "ingest",
            "args": {
                "orgId": org_id,
                "userId": user_id,
                "factoryProjectId": factory_project_id,
                "issues": [issue.to_json()],
            },
        }));
        self.fail("ingest", Some(factory_project_id))
    }

    fn warn(&mut self, message: &str, fields: Value) {
        self.logs
            .push(format!("[Mastra Factory] WARN {message} {}\n", fields));
    }

    fn on_unverified_dropped(&mut self) {
        self.dropped_count += 1;
    }
}

fn run_ready<T>(future: impl Future<Output = T>) -> Result<T, String> {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => Ok(value),
        Poll::Pending => Err("synthetic ports unexpectedly suspended".to_owned()),
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn required_text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    text(value, key).ok_or_else(|| format!("missing string field {key}"))
}

fn event_view(value: &Value) -> Result<ConnectEventDelivery<'_>, String> {
    Ok(ConnectEventDelivery {
        id: required_text(value, "id")?,
        connection_id: required_text(value, "connectionId")?,
        dedupe_key: required_text(value, "dedupeKey")?,
        unverified: value
            .get("unverified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        payload_parse_error: value
            .get("payloadParseError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        payload: value.get("payload"),
    })
}

fn shared_work_item(value: &Value) -> SharedWorkItem {
    let external_source = value
        .get("externalSource")
        .and_then(Value::as_object)
        .map(|source| SharedExternalSource {
            integration_id: source
                .get("integrationId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            source_type: source
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_owned),
            external_id: source
                .get("externalId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            url: source.get("url").and_then(Value::as_str).map(str::to_owned),
        });
    let linear_issue_id = value
        .get("workItem")
        .and_then(|item| item.get("metadata"))
        .and_then(|metadata| metadata.get("linearIssueId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    SharedWorkItem {
        external_source,
        linear_issue_id,
    }
}

fn synthetic_event(dedupe_key: String, id: String) -> Value {
    json!({
        "id": id,
        "connectionId": "connection-1",
        "dedupeKey": dedupe_key,
        "unverified": false,
        "payloadParseError": false,
        "payload": { "type": "Comment" },
    })
}

fn events_for(input: &Value) -> Result<Vec<Value>, String> {
    if let Some(generated) = input.get("generated") {
        let count = generated
            .get("uniqueIgnoredKeys")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| "generated event count is missing".to_owned())?;
        let first_key = required_text(generated, "firstKey")?;
        let new_key = required_text(generated, "newKey")?;
        let mut events = Vec::with_capacity(count.saturating_add(3));
        events.push(synthetic_event(
            first_key.to_owned(),
            "event-first".to_owned(),
        ));
        for index in 1..count {
            events.push(synthetic_event(
                format!("key-{index:04}"),
                format!("event-key-{index:04}"),
            ));
        }
        events.push(synthetic_event(
            first_key.to_owned(),
            "event-duplicate-oldest".to_owned(),
        ));
        events.push(synthetic_event(
            new_key.to_owned(),
            "event-newest".to_owned(),
        ));
        events.push(synthetic_event(
            first_key.to_owned(),
            "event-evicted-oldest".to_owned(),
        ));
        return Ok(events);
    }
    input
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| "event list is missing".to_owned())
}

fn result_summary(results: &[Value], unique_keys: usize) -> Value {
    let counts = results.iter().fold(BTreeMap::new(), |mut counts, result| {
        let key = text(result, "ok").map_or_else(|| "error".to_owned(), str::to_owned);
        *counts.entry(key).or_insert(0_usize) += 1;
        counts
    });
    let samples = [0, unique_keys, unique_keys + 1, unique_keys + 2]
        .iter()
        .filter_map(|index| results.get(*index).cloned())
        .collect::<Vec<_>>();
    json!({ "count": results.len(), "counts": counts, "samples": samples })
}

fn run_scenario(scenario: &Value) -> Result<Value, String> {
    let input = scenario
        .get("input")
        .ok_or_else(|| "scenario input is missing".to_owned())?;
    let mut ports = FakePorts::new(input.to_owned());
    let mut recent_keys = RecentKeys::new();
    let events = events_for(input)?;
    let mut results = Vec::with_capacity(events.len());
    for (index, event) in events.iter().enumerate() {
        ports.current_event = index;
        let delivery = event_view(event)?;
        let result = run_ready(handle_linear_connect_event(
            delivery,
            &mut ports,
            &mut recent_keys,
        ))?;
        results.push(match result {
            Ok(outcome) => json!({ "ok": outcome.as_str() }),
            Err(error) => json!({ "err": { "name": "Error", "message": error.to_string() } }),
        });
    }
    let result_view = input
        .get("generated")
        .and_then(|generated| generated.get("uniqueIgnoredKeys"))
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .map_or_else(
            || Value::Array(results.clone()),
            |count| result_summary(&results, count),
        );
    Ok(json!({
        "name": text(scenario, "name"),
        "results": result_view,
        "calls": ports.calls,
        "logs": ports.logs,
        "droppedCount": ports.dropped_count,
        "recentKeyCount": recent_keys.len(),
    }))
}

#[test]
fn installed_connect_handler_replays_with_exact_calls_outcomes_and_logs() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or_else(|| "fixture scenarios are missing".to_owned())?;
    let expected_count = fixture
        .get("scenarioCount")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| "fixture scenario count is missing".to_owned())?;
    if scenarios.len() != expected_count {
        return Err(format!(
            "expected {expected_count} cases, found {}",
            scenarios.len()
        ));
    }
    for scenario in scenarios {
        let expected = json!({
            "name": text(scenario, "name"),
            "results": scenario.get("results"),
            "calls": scenario.get("calls"),
            "logs": scenario.get("logs"),
            "droppedCount": scenario.get("droppedCount"),
            "recentKeyCount": scenario.get("recentKeyCount"),
        });
        let actual = run_scenario(scenario)?;
        if actual != expected {
            return Err(format!(
                "scenario {} differed from captured export: expected {expected}, got {actual}",
                text(scenario, "name").map_or_else(|| "<unnamed>".to_owned(), str::to_owned),
            ));
        }
    }
    Ok(())
}
