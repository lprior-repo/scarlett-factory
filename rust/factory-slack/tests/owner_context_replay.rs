#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_owner_context.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `prepareExistingSessionOwnerContext`).
//! Capture method: rust/MAP.md ("factory-slack").

use factory_slack::association::{
    RunBindings, SessionRow, SessionStore, ThreadRef, ThreadStore, Visibility,
};
use factory_slack::owner_context::{
    OwnerError, OwnerRequest, OwnerStatus, RunFactory, SessionPrep, SessionRunPreparer,
    ThreadRunBindings, prepare_existing_session_owner, resolve_run_project,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_owner_context.jsonl");

/// The Slack thread every fixture case answers.
const SLACK_THREAD_ID: &str = "slack:C1:1";

/// Session rows as the source-control store holds them. Every row has a
/// source-control entry, so `has_source_control` is membership.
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

/// The fixtures have no memory threads.
struct NoThreads;

impl ThreadStore for NoThreads {
    fn thread_by_id(&self, _thread_id: &str) -> Option<ThreadRef> {
        None
    }
}

/// The fixtures have no run bound to a session, so `has_run_binding` is false.
struct NoRunBindings;

impl RunBindings for NoRunBindings {
    fn has_run_binding(&self, _org_id: &str, _project_id: &str, _session_id: &str) -> bool {
        false
    }
}

/// The fixture's thread-run binding project, when one exists.
struct Binding(Option<String>);

impl ThreadRunBindings for Binding {
    fn find_run_project(
        &self,
        _org_id: &str,
        _resource_id: &str,
        _session_id: &str,
        _thread_id: &str,
    ) -> Option<String> {
        self.0.clone()
    }
}

/// Mirrors the organization checks of `prepareSessionRunContext` that the
/// owner check depends on; its tenant-credential side effects are not ported.
struct Preparer<'a>(&'a Rows);

impl SessionRunPreparer for Preparer<'_> {
    fn prepare(&self, session_id: &str, expected_org_id: &str) -> SessionPrep {
        let Some(row) = self.0.session_by_id(session_id) else {
            return SessionPrep::OrganizationUnresolved;
        };
        if row.org_id.trim().is_empty() {
            SessionPrep::OrganizationUnresolved
        } else if row.org_id != expected_org_id {
            SessionPrep::OrganizationMismatch
        } else {
            SessionPrep::Prepared
        }
    }
}

fn row_from(json: &Value) -> SessionRow {
    SessionRow {
        session_id: json["sessionId"].as_str().unwrap().to_owned(),
        org_id: json["orgId"].as_str().unwrap().to_owned(),
        user_id: json["userId"].as_str().unwrap().to_owned(),
        visibility: match json["visibility"].as_str().unwrap() {
            "private" => Visibility::Private,
            _ => Visibility::Org,
        },
        factory_project_id: json["factoryProjectId"].as_str().map(str::to_owned),
        branch: None,
        origin_session_id: None,
    }
}

/// The JS result shape: `{status, runFactory?}`, or the error message.
fn observed(
    outcome: Result<OwnerStatus, OwnerError>,
    binding: &Binding,
) -> (Value, Option<String>) {
    match outcome {
        Err(error) => (Value::Null, Some(error.to_string())),
        Ok(OwnerStatus::AccessDenied) => (json!({"status": "access-denied"}), None),
        Ok(OwnerStatus::OrganizationMismatch) => (json!({"status": "organization-mismatch"}), None),
        Ok(OwnerStatus::Ready(run)) => {
            let run_factory = match run {
                RunFactory::None => json!({"kind": "none"}),
                RunFactory::NewThread => json!({"kind": "new-thread"}),
                RunFactory::Session(session) => json!({
                    "kind": "session",
                    "projectId": resolve_run_project(binding, &session),
                }),
            };
            (json!({"status": "ready", "runFactory": run_factory}), None)
        }
    }
}

#[test]
fn owner_context_matches_original() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let expected = &case["expected"];

        let rows = Rows(
            input["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(row_from)
                .collect(),
        );
        let internal = input["thread"].as_object().map(|thread| ThreadRef {
            id: thread["id"].as_str().unwrap().to_owned(),
            resource_id: thread["resourceId"].as_str().unwrap().to_owned(),
            factory_session_id: None,
        });
        let binding = Binding(input["bindingProject"].as_str().map(str::to_owned));
        let request = OwnerRequest {
            slack_thread_id: SLACK_THREAD_ID,
            expected_org_id: input["expectedOrgId"].as_str(),
            sender_user_id: input["senderUserId"].as_str(),
            require_internal_thread: input["requireInternalThread"].as_bool().unwrap(),
            has_source_controls: input["sourceControls"].as_u64().unwrap() > 0,
        };

        let outcome = prepare_existing_session_owner(
            &rows,
            &NoThreads,
            &NoRunBindings,
            &Preparer(&rows),
            internal.as_ref(),
            &request,
        );
        let (result, error) = observed(outcome, &binding);

        assert_eq!(
            error,
            expected["error"].as_str().map(str::to_owned),
            "{name}: error"
        );
        if error.is_none() {
            assert_eq!(result, expected["result"], "{name}: result");
        }
        cases += 1;
    }
    assert_eq!(cases, 13, "fixture row count changed");
}
