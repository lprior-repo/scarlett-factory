use std::sync::{Mutex, PoisonError};

use scarlett_runtime::gitlab::intake_lookup::{GitLabIntakePorts, lookup_gitlab_intake};
use scarlett_runtime::integration_core::Failure;
use serde_json::{Value, json};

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

impl GitLabIntakePorts for Fake<'_> {
    async fn connections_with_repositories(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<Value>, Failure> {
        if self.case["flags"]["sourceControl"] == "absent" {
            return Ok(Vec::new());
        }
        self.record(
            "listWithRepositories",
            json!({ "orgId": org_id, "factoryProjectIds": [factory_project_id] }),
        );
        self.fail_if("listThrows", "db down")?;
        Ok(self.case["connections"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    async fn resolve_connection(&self, external_id: &Value, host: &str) -> Result<String, Failure> {
        self.record("resolveConnection", json!([external_id, host]));
        self.fail_if("resolveThrows", "resolve down")?;
        Ok("conn-1".to_owned())
    }

    async fn read_work_item(
        &self,
        connection_id: &str,
        project_id: &Value,
        kind: &str,
        iid: f64,
    ) -> Result<Option<Value>, Failure> {
        self.record(
            "readWorkItem",
            json!([connection_id, project_id, kind, whole(iid)]),
        );
        self.fail_if("itemThrows", "not found")?;
        Ok(self.case.get("item").filter(|v| !v.is_null()).cloned())
    }

    async fn member_access_level(
        &self,
        connection_id: &str,
        project_id: &Value,
        username: &Value,
    ) -> Result<Option<f64>, Failure> {
        self.record(
            "getProjectMemberAccessLevel",
            json!([connection_id, project_id, username]),
        );
        self.fail_if("memberThrows", "member down")?;
        Ok(self.case.get("memberLevel").and_then(Value::as_f64))
    }
}

async fn replay(case: &Value) -> (Result<Option<Value>, String>, Vec<Value>) {
    let fake = Fake {
        case,
        calls: Mutex::new(Vec::new()),
    };
    let scope = &case["scope"];
    let got = lookup_gitlab_intake(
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

#[test]
fn intake_lookup_matches_captured_cases() -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(async {
            let fixture: Value = serde_json::from_str(include_str!("fixtures/intake_lookup.json"))
                .unwrap_or_default();
            assert_eq!(
                fixture["source"],
                "@scarlett/factory/dist/integrations/gitlab/intake-lookup.js"
            );
            assert_eq!(fixture["runtime"], "Node v24.14.0");
            let cases = fixture["cases"].as_array().cloned().unwrap_or_default();
            assert_eq!(cases.len(), 42);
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
        });
    Ok(())
}
