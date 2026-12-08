//! Replays `fixtures/gitlab_member_gate.jsonl`, captured from the installed
//! `@mastra/factory` GitLab webhook dispatch, against the Rust member gate.
//! Each row compares the trust decision and the exact provider calls.

use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_integration_core::member_access::{
    GitLabMemberAccess, GitLabSubscription, is_trusted_gitlab_sender,
};
use factory_integration_core::{BoxFuture, Failure};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURES: &str = include_str!("fixtures/gitlab_member_gate.jsonl");

/// How a fixture row's member lookup behaves.
#[derive(Clone)]
enum Access {
    Level(i64),
    Undefined,
    Null,
    Failed,
    Timeout,
}

impl Access {
    fn parse(value: &Value) -> Result<Self, Box<dyn Error>> {
        Ok(match value {
            Value::Object(map) => Self::Level(map["level"].as_i64().ok_or("bad level")?),
            Value::String(text) => match text.as_str() {
                "undefined" => Self::Undefined,
                "null" => Self::Null,
                "failed" => Self::Failed,
                "timeout" => Self::Timeout,
                other => return Err(format!("unknown access {other}").into()),
            },
            other => return Err(format!("unexpected access {other}").into()),
        })
    }
}

/// Records each provider call in the order the fixture names them. The
/// fixture's connection (`conn_active`) and lookup behavior come from the row.
struct FakeGitLab {
    access: Access,
    calls: Mutex<Vec<Value>>,
}

impl GitLabMemberAccess for FakeGitLab {
    fn resolve_active_connection_for_host<'a>(
        &'a self,
        installation_external_id: &'a str,
        host: &'a str,
    ) -> BoxFuture<'a, String> {
        Box::pin(async move {
            self.calls
                .lock()
                .map_err(|_| Failure("poisoned".into()))?
                .push(json!({ "resolve": [installation_external_id, host] }));
            Ok("conn_active".to_owned())
        })
    }

    fn member_access_level<'a>(
        &'a self,
        connection_id: &'a str,
        project_id: &'a str,
        username: &'a str,
    ) -> BoxFuture<'a, Option<i64>> {
        Box::pin(async move {
            self.calls
                .lock()
                .map_err(|_| Failure("poisoned".into()))?
                .push(json!({ "lookup": [connection_id, project_id, username] }));
            match &self.access {
                Access::Level(level) => Ok(Some(*level)),
                Access::Undefined | Access::Null => Ok(None),
                Access::Failed => Err(Failure("provider rejected".into())),
                Access::Timeout => {
                    // Sleep past the gate's timeout; the gate must refuse without
                    // waiting for this to finish.
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    Ok(Some(40))
                }
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn trusted_gitlab_sender_matches_fixtures() -> TestResult {
    for line in FIXTURES.lines() {
        let row: Value = serde_json::from_str(line)?;
        let name = row["name"].as_str().ok_or("missing name")?;
        let kind = row["kind"].as_str().ok_or("missing kind")?;
        let sender = row["sender"].as_str();
        let access = Access::parse(&row["access"])?;
        let gitlab = Arc::new(FakeGitLab {
            access,
            calls: Mutex::new(Vec::new()),
        });
        let client: Option<Arc<dyn GitLabMemberAccess>> =
            if row["has_gitlab"].as_bool() == Some(true) {
                Some(gitlab.clone())
            } else {
                None
            };
        let subscription = GitLabSubscription {
            installation_external_id: "conn_1",
            host: "gitlab.example.com",
            project_id: "7",
        };
        let trusted =
            is_trusted_gitlab_sender(client.as_ref(), kind, sender, &subscription).await;
        let calls = gitlab.calls.lock().map_err(|_| "poisoned lock")?.clone();
        let rejected = !trusted;
        assert_eq!(
            json!({ "rejected": rejected, "lookup_calls": calls }),
            json!({ "rejected": row["rejected"], "lookup_calls": row["lookup_calls"] }),
            "gitlab member gate row {name}"
        );
    }
    Ok(())
}
