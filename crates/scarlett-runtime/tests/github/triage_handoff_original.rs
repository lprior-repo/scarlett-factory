use std::{
    error::Error,
    future::Future,
    io,
    sync::Mutex,
    task::{Context, Poll, Waker},
};

use scarlett_runtime::github::triage_handoff::{
    OwnRepository, TriageCommentLocks, TriageInstallationLookup, TriageSessionResolver,
    TriageSessionTarget, TriageUpsertSink, UpsertTriageCommentInput, UpsertTriageCommentOutput,
    upsert_factory_triage_comment,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/triage_handoff_original.json");

struct ReplayPorts {
    target: Result<TriageSessionTarget, String>,
    installation: Result<Option<String>, String>,
    provider: Result<UpsertTriageCommentOutput, String>,
    calls: Mutex<Vec<Value>>,
}

impl ReplayPorts {
    fn record(&self, name: &str, args: Value) -> Result<(), String> {
        self.calls
            .lock()
            .map_err(|error| error.to_string())?
            .push(json!({"name":name, "args":args}));
        Ok(())
    }
}

impl TriageSessionResolver for ReplayPorts {
    async fn resolve_session_target(&self) -> Result<TriageSessionTarget, String> {
        self.record("resolveSessionTarget", json!([]))?;
        self.target.clone()
    }
}

impl TriageInstallationLookup for ReplayPorts {
    async fn installation_external_id(
        &self,
        org_id: &str,
        installation_id: &str,
    ) -> Result<Option<String>, String> {
        self.record(
            "installations.get",
            json!([{"orgId":org_id, "id":installation_id}]),
        )?;
        self.installation.clone()
    }
}

impl TriageUpsertSink for ReplayPorts {
    async fn upsert_triage_comment(
        &self,
        installation_id: i64,
        repository: &str,
        issue_number: i64,
        body: &str,
    ) -> Result<UpsertTriageCommentOutput, String> {
        self.record(
            "upsertFactoryTriageComment",
            json!([{
                "installationId":installation_id,
                "repository":repository,
                "issueNumber":issue_number,
                "body":body,
            }]),
        )?;
        self.provider.clone()
    }
}

fn replay_ports(spec: &Value) -> ReplayPorts {
    let target = if spec["foreign"] == true {
        Err("The active session does not belong to this Factory.".to_owned())
    } else {
        Ok(TriageSessionTarget {
            org_id: "fixture-org".to_owned(),
            factory_project_id: "factory/project #1".to_owned(),
            session_id: "controller-session".to_owned(),
            thread_id: "thread/1".to_owned(),
            own: (spec["own"] != false).then(|| OwnRepository {
                installation_id: "installation-1".to_owned(),
                external_id: "repository-external".to_owned(),
                slug: "acme/widgets".to_owned(),
            }),
        })
    };
    let installation = match spec["failure"].as_str() {
        Some(error) => Err(error.to_owned()),
        None => Ok(spec["externalId"].as_str().map(str::to_owned)),
    };
    let provider = match spec["providerFailure"].as_str() {
        Some(error) => Err(error.to_owned()),
        None => Ok(UpsertTriageCommentOutput {
            action: "created".to_owned(),
            comment_id: "902".to_owned(),
            url: "https://github.example.invalid/acme/widgets/issues/42#comment-902".to_owned(),
        }),
    };
    ReplayPorts {
        target,
        installation,
        provider,
        calls: Mutex::default(),
    }
}

fn poll_once<T>(future: impl Future<Output = T>) -> Result<T, io::Error> {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => Ok(value),
        Poll::Pending => Err(io::Error::other("unexpected pending replay future")),
    }
}

fn project_oracle_calls(calls: &[Value]) -> Vec<Value> {
    let mut projected = vec![json!({"name":"resolveSessionTarget", "args":[]})];
    projected.extend(
        calls
            .iter()
            .filter(|call| {
                matches!(
                    call["name"].as_str(),
                    Some("installations.get" | "upsertFactoryTriageComment")
                )
            })
            .cloned(),
    );
    projected
}

#[test]
fn triage_handoff_matches_installed_original() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    let locks = TriageCommentLocks::default();
    for case in cases {
        let spec = &case["spec"];
        let name = spec["name"].as_str().ok_or("missing scenario name")?;
        let body = case["input"]["body"].as_str().ok_or("missing issue body")?;
        let issue_number = case["input"]["issueNumber"]
            .as_i64()
            .ok_or("missing issue number")?;
        let input = UpsertTriageCommentInput {
            issue_number,
            body,
            public_origin: case["publicOrigin"].as_str(),
        };
        let ports = replay_ports(spec);
        let actual = match poll_once(upsert_factory_triage_comment(
            &locks, &ports, &ports, &ports, input,
        ))? {
            Ok(value) => {
                json!({"value":{"action":value.action, "commentId":value.comment_id, "url":value.url}})
            }
            Err(error) => json!({"error":error}),
        };
        let actual_calls = ports
            .calls
            .into_inner()
            .map_err(|error| io::Error::other(error.to_string()))?;
        let expected_calls =
            project_oracle_calls(case["calls"].as_array().ok_or("missing oracle calls")?);
        assert_eq!(actual, case["outcome"], "{name}: result");
        assert_eq!(actual_calls, expected_calls, "{name}: boundary calls");
    }
    Ok(())
}
