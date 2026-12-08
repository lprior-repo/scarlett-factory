#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_channel_session.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `createChannelSessionResolver`).
//! Capture method: rust/MAP.md ("factory-slack").

use factory_slack::association::{
    RunBindings, SessionRow, SessionStore, ThreadRef, ThreadStore, Visibility,
};
use factory_slack::channel_session::plan_channel_session;
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_channel_session.jsonl");
const CONTROLLER_ID: &str = "ctrl-1";

/// Session rows of the single source-control provider. Membership is the
/// source-control lookup.
struct Rows(Vec<SessionRow>);

impl SessionStore for Rows {
    fn session_by_id(&self, session_id: &str) -> Option<SessionRow> {
        self.0
            .iter()
            .find(|row| row.session_id == session_id)
            .cloned()
    }
    fn has_source_control(&self, session_id: &str) -> bool {
        self.session_by_id(session_id).is_some()
    }
}

/// The controller's view of one thread, if it has one.
struct Queried(Option<ThreadRef>);

impl ThreadStore for Queried {
    fn thread_by_id(&self, thread_id: &str) -> Option<ThreadRef> {
        self.0.clone().filter(|thread| thread.id == thread_id)
    }
}

/// The fixtures have no run bound to a session.
struct NoRuns;

impl RunBindings for NoRuns {
    fn has_run_binding(&self, _org_id: &str, _project_id: &str, _session_id: &str) -> bool {
        false
    }
}

fn thread_of(value: &Value) -> ThreadRef {
    ThreadRef {
        id: value["id"].as_str().unwrap().to_owned(),
        resource_id: value["resourceId"].as_str().unwrap().to_owned(),
        factory_session_id: value["metadata"]["factorySessionId"]
            .as_str()
            .map(str::to_owned),
    }
}

fn row_of(value: &Value) -> SessionRow {
    SessionRow {
        session_id: value["sessionId"].as_str().unwrap().to_owned(),
        org_id: value["orgId"].as_str().unwrap().to_owned(),
        user_id: value["userId"].as_str().unwrap().to_owned(),
        visibility: match value["visibility"].as_str().unwrap() {
            "org" => Visibility::Org,
            "private" => Visibility::Private,
            other => panic!("unknown visibility {other}"),
        },
        factory_project_id: value["factoryProjectId"].as_str().map(str::to_owned),
        branch: None,
        origin_session_id: None,
    }
}

/// The JS `createSession` argument, in the fixture's shape.
fn session_json(planned: &factory_slack::channel_session::PlannedSession) -> Value {
    let mut session = json!({
        "id": planned.id,
        "ownerId": planned.owner_id,
        "resourceId": planned.resource_id,
        "threadId": planned.thread_id,
    });
    if let Some(project) = &planned.factory_project_id {
        session["tags"] = json!({ "factoryProjectId": project });
    }
    session
}

#[test]
fn channel_session_plan_matches_captured_js() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let thread = thread_of(&input["thread"]);
        let queried = input["queried"]
            .is_object()
            .then(|| thread_of(&input["queried"]));
        let rows = Rows(
            input["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(row_of)
                .collect(),
        );
        let threads = Queried(queried.clone());
        let got = plan_channel_session(&rows, &threads, &NoRuns, CONTROLLER_ID, &thread, queried);
        let actual = match got {
            Ok(planned) => json!({ "session": session_json(&planned) }),
            Err(error) => json!({ "error": error.to_string() }),
        };
        assert_eq!(actual, case["expected"], "case {name}");
        cases += 1;
    }
    assert_eq!(cases, 7);
}
