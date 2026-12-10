//! Replays `githubIntakeLookup` cases captured from the original JS
//! (`dist/integrations/github/intake-lookup.js`). The capture echoes `cardRuleFacts` and
//! `externalSourceForWorkItem` as their computed output, and wires the ports to each case's
//! connections, item and flags.

use std::sync::{Mutex, PoisonError};

use factory_github::intake_lookup::{GitHubIntakePorts, Read, lookup_github_intake};
use factory_integration_core::Failure;
use serde_json::{Value, json};

/// JS numbers have no integer type; whole values are written as integers, as in the fixture.
fn whole(value: f64) -> Value {
    if value.fract() == 0.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

struct Fake<'a> {
    case: &'a Value,
    calls: Mutex<Vec<Value>>,
}

impl Fake<'_> {
    fn flag(&self, name: &str) -> bool {
        self.case["flags"][name].as_bool().unwrap_or(false)
    }

    fn record(&self, op: &str, args: Value) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(json!({ "op": op, "args": args }));
    }

    fn fail_if(&self, flag: &str, message: &str) -> Result<(), Failure> {
        if self.flag(flag) {
            return Err(Failure(message.to_owned()));
        }
        Ok(())
    }
}

impl GitHubIntakePorts for Fake<'_> {
    async fn connections_with_repositories(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Option<Vec<Value>>, Failure> {
        if self.case["flags"]["sourceControl"] == "absent" {
            return Ok(None);
        }
        self.record(
            "listWithRepositories",
            json!({ "orgId": org_id, "factoryProjectIds": [factory_project_id] }),
        );
        self.fail_if("listThrows", "db down")?;
        Ok(Some(
            self.case["connections"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        ))
    }

    async fn fetch_issue_state(&self, read: &Read) -> Result<Option<Value>, Failure> {
        self.record(
            "fetchIssueState",
            json!({
                "installationId": whole(read.installation_id),
                "repository": read.repository,
                "number": whole(read.number),
            }),
        );
        self.fail_if("issueThrows", "issue down")?;
        Ok(self.case.get("issue").cloned())
    }

    async fn fetch_pull_request_state(&self, read: &Read) -> Result<Option<Value>, Failure> {
        self.record(
            "fetchPullRequestState",
            json!({
                "installationId": whole(read.installation_id),
                "repository": read.repository,
                "number": whole(read.number),
            }),
        );
        self.fail_if("prThrows", "pr down")?;
        Ok(self.case.get("pullRequest").cloned())
    }

    async fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &Value,
    ) -> Result<Option<String>, Failure> {
        self.record(
            "getRepositoryCollaboratorPermission",
            json!([whole(installation_id), repository, login]),
        );
        self.fail_if("permissionThrows", "permission down")?;
        Ok(self.case["permission"].as_str().map(str::to_owned))
    }
}

async fn replay(case: &Value) -> (Result<Option<Value>, String>, Vec<Value>) {
    let fake = Fake {
        case,
        calls: Mutex::new(Vec::new()),
    };
    let scope = &case["scope"];
    let got = lookup_github_intake(
        &fake,
        scope["orgId"].as_str().unwrap_or_default(),
        scope["factoryProjectId"].as_str().unwrap_or_default(),
        case["url"].as_str().unwrap_or_default(),
    )
    .await
    .map_err(|failure| failure.0);
    (
        got,
        fake.calls
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner),
    )
}

#[tokio::test]
async fn intake_lookup_matches_captured_cases() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/intake_lookup.json")).unwrap_or_default();
    let cases = fixture["cases"].as_array().cloned().unwrap_or_default();
    assert_eq!(cases.len(), 38);
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let (got, calls) = replay(case).await;
        let want_calls = case["calls"].as_array().cloned().unwrap_or_default();
        assert_eq!(calls, want_calls, "calls for case {name}");
        let expected = &case["result"];
        if expected["kind"] == "error" {
            let message = expected["message"].as_str().unwrap_or_default();
            assert_eq!(got.err().as_deref(), Some(message), "error for case {name}");
        } else {
            let want = (!expected["value"].is_null()).then(|| expected["value"].clone());
            assert_eq!(got.ok().flatten(), want, "value for case {name}");
        }
    }
}
