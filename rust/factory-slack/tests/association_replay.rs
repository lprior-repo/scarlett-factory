#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_threads.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js` `slackThreadSessionId`). Capture method:
//! rust/MAP.md ("factory-slack").

use std::collections::{HashMap, HashSet};

use factory_slack::association::{
    Resolved, RunBindings, SessionRow, SessionStore, ThreadRef, ThreadStore, Visibility,
    memory_resource_of, slack_thread_session_id,
};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_threads.jsonl");

struct Fixture {
    sessions: HashMap<String, SessionRow>,
    threads: HashMap<String, ThreadRef>,
    source_control: HashSet<String>,
    runs: HashSet<String>,
}

impl SessionStore for Fixture {
    fn session_by_id(&self, session_id: &str) -> Option<SessionRow> {
        self.sessions.get(session_id).cloned()
    }
    fn has_source_control(&self, session_id: &str) -> bool {
        self.source_control.contains(session_id)
    }
}

impl ThreadStore for Fixture {
    fn thread_by_id(&self, thread_id: &str) -> Option<ThreadRef> {
        self.threads.get(thread_id).cloned()
    }
}

impl RunBindings for Fixture {
    fn has_run_binding(&self, _org: &str, _project: &str, session_id: &str) -> bool {
        self.runs.contains(session_id)
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn session_row(value: &Value) -> SessionRow {
    SessionRow {
        session_id: text(value, "sessionId"),
        org_id: text(value, "orgId"),
        user_id: text(value, "userId"),
        visibility: match value.get("visibility").and_then(Value::as_str) {
            Some("org") => Visibility::Org,
            _ => Visibility::Private,
        },
        factory_project_id: value
            .get("factoryProjectId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        branch: value
            .get("branch")
            .and_then(Value::as_str)
            .map(str::to_owned),
        origin_session_id: value
            .get("originSessionId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

fn thread_ref(value: &Value) -> ThreadRef {
    ThreadRef {
        id: text(value, "id"),
        resource_id: text(value, "resourceId"),
        factory_session_id: value
            .get("metadata")
            .and_then(|metadata| metadata.get("factorySessionId"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
    }
}

fn string_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn thread_fixtures_replay_against_original_js() {
    let mut checked = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = text(&case, "name");
        let fixture = Fixture {
            sessions: case["rows"]
                .as_object()
                .unwrap()
                .values()
                .map(|row| (text(row, "sessionId"), session_row(row)))
                .collect(),
            threads: case["threads"]
                .as_object()
                .unwrap()
                .values()
                .map(|row| (text(row, "id"), thread_ref(row)))
                .collect(),
            source_control: string_list(&case, "source_control").into_iter().collect(),
            runs: string_list(&case, "runs").into_iter().collect(),
        };
        let thread = thread_ref(&case["thread"]);
        let got = slack_thread_session_id(&fixture, &fixture, &fixture, &thread);
        let expected = &case["expected"];
        let want = if expected.get("unclaimed").is_some() {
            Some(Resolved::Unclaimed)
        } else {
            expected
                .get("session_id")
                .and_then(Value::as_str)
                .map(|id| Resolved::Session(id.to_owned()))
        };
        assert_eq!(got, want, "fixture: {name}");
        checked += 1;
    }
    assert_eq!(checked, 10);
}

const MEMORY_FIXTURES: &str = include_str!("fixtures/memory_resource.jsonl");

#[test]
fn memory_resource_fixtures_replay_against_original_js() {
    let mut checked = 0;
    for line in MEMORY_FIXTURES
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = text(&case, "name");
        let session = session_row(&case["session"]);
        let own = case["own"].as_str().filter(|own| !own.is_empty());
        let run_bound = case["runBound"].as_bool().unwrap();
        let got = memory_resource_of(&session, own, run_bound);
        let want = case["expected"]["resource"].as_str().unwrap();
        assert_eq!(got, want, "memory resource mismatch: {name}");
        checked += 1;
    }
    assert_eq!(checked, 6, "fixture file lost cases");
}
