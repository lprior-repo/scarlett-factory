#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/session_switch.json`, captured from the original JS: the real
//! `factory_switch_session_model.execute` and `sessionModel` from the installed dist,
//! driven by a stub controller/session/work-item world. The usable-model list in each
//! world is the output of the real `buildModelCatalog` (server branch) for that world's
//! credentials, recorded as input. Capture method: rust/MAP.md ("session switch").

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use mastra_agent::session_switch::{
    LiveSession, SwitchPorts, ThreadRecord, session_model, switch_session_model,
};
use mastra_agent::session_tools::{ModelCatalog, SessionRow, ToolScope};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/session_switch.json");

struct World {
    row_json: Value,
    binding: Option<String>,
    current_thread: Option<String>,
    live_model: Option<String>,
    threads: BTreeMap<String, ThreadRecord>,
    messaging: bool,
    set_live: bool,
    set_error: Option<String>,
    messaging_calls: Cell<usize>,
    usable: Vec<String>,
    known: BTreeSet<String>,
    set_calls: RefCell<Vec<Value>>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn world_of(value: &Value) -> World {
    let threads = value["threads"]
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(id, thread)| {
                    (
                        id.clone(),
                        ThreadRecord {
                            resource_id: text(thread, "resourceId"),
                            current_model_id: thread["metadata"]["currentModelId"].clone(),
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let known = value["listedModels"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .map(|model| model["id"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default();
    let usable = value["catalogUsable"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .map(|id| id.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default();
    World {
        row_json: value["row"].clone(),
        binding: text(value, "binding"),
        current_thread: text(value, "currentThread"),
        live_model: text(value, "liveModel"),
        threads,
        messaging: value["messaging"].as_bool().unwrap_or(false),
        set_live: value["setLive"].as_bool().unwrap_or(false),
        set_error: text(value, "setError"),
        messaging_calls: Cell::new(0),
        usable,
        known,
        set_calls: RefCell::new(Vec::new()),
    }
}

impl SwitchPorts for World {
    fn session_row(&self, _session_id: &str) -> Option<SessionRow> {
        if self.row_json.is_null() {
            return None;
        }
        Some(SessionRow {
            org_id: text(&self.row_json, "orgId").unwrap(),
            factory_project_id: text(&self.row_json, "factoryProjectId"),
            user_id: text(&self.row_json, "userId").unwrap(),
            origin_session_id: text(&self.row_json, "originSessionId"),
        })
    }

    fn messaging_available(&self) -> bool {
        self.messaging_calls.set(self.messaging_calls.get() + 1);
        self.messaging
    }

    fn binding_thread(&self, _row: &SessionRow, _session_id: &str) -> Option<String> {
        self.binding.clone()
    }

    fn live_session(&self, _session_id: &str) -> Option<LiveSession> {
        // The stub mirrors the capture: getSession is null without a current thread.
        let thread_id = self.current_thread.clone()?;
        Some(LiveSession {
            thread_id: Some(thread_id),
            model: self.live_model.clone(),
        })
    }

    fn newest_factory_thread(&self, _session_id: &str) -> Option<String> {
        // The capture's queryThreads returned no threads in every world.
        None
    }

    fn thread_record(&self, thread_id: &str) -> Option<ThreadRecord> {
        self.threads.get(thread_id).map(|thread| ThreadRecord {
            resource_id: thread.resource_id.clone(),
            current_model_id: thread.current_model_id.clone(),
        })
    }

    fn model_catalog(
        &self,
        _session_id: &str,
        _thread_id: &str,
        _resource_id: &str,
    ) -> Result<ModelCatalog, String> {
        Ok(ModelCatalog {
            usable: self.usable.clone(),
            known: self.known.clone(),
            scope_label: "server",
        })
    }

    fn set_thread_model(
        &self,
        resource_id: &str,
        thread_id: &str,
        model_id: &str,
    ) -> Result<bool, String> {
        self.set_calls.borrow_mut().push(json!({
            "method": "setThreadModel",
            "resourceId": resource_id,
            "threadId": thread_id,
            "modelId": model_id,
        }));
        match &self.set_error {
            Some(error) => Err(error.clone()),
            None => Ok(self.set_live),
        }
    }
}

fn scope_of(value: &Value) -> ToolScope {
    ToolScope {
        org_id: text(value, "orgId").unwrap(),
        factory_project_id: text(value, "factoryProjectId").unwrap(),
        user_id: text(value, "userId").unwrap(),
        session_id: text(value, "sessionId").unwrap(),
        interactive: value["interactive"].as_bool().unwrap(),
    }
}

fn outcome(result: Result<Value, String>) -> Value {
    match result {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

#[test]
fn session_switch_fixtures_replay_against_original_js() {
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    let cases = fixtures["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 32);

    for case in cases {
        let name = case["name"].as_str().unwrap();
        let world = world_of(&case["input"]["world"]);
        let actual = if case["kind"].as_str() == Some("sessionModel") {
            json!({ "ok": true, "value": session_model(&world, "s1") })
        } else {
            let scope = scope_of(&case["input"]["scope"]);
            let args = &case["input"]["args"];
            let model_id = args["modelId"].as_str();
            let result = switch_session_model(
                &world,
                &scope,
                args["sessionId"].as_str().unwrap(),
                model_id,
            );
            outcome(result)
        };
        assert_eq!(actual, case["expected"], "case: {name}");

        if let Some(expected_calls) = case["setCalls"].as_array() {
            assert_eq!(
                world.set_calls.borrow().as_slice(),
                expected_calls.as_slice(),
                "setCalls: {name}"
            );
        }

        if let Some(expected) = case["messagingCalls"].as_u64() {
            assert_eq!(
                world.messaging_calls.get(),
                usize::try_from(expected).unwrap(),
                "messagingCalls: {name}"
            );
        }
    }
}
