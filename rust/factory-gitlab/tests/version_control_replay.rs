//! Replays `fixtures/version_control.json`, captured from the original `version-control.js`
//! (narrow surface) against a fake GitLab. Each case records the GitLab requests, the context
//! resolutions and storage calls, and the outcome, which must match the capture exactly.

use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;

use factory_gitlab::api::{GitLabApiClient, HttpRequest, HttpResponse, HttpTransport};
use factory_gitlab::version_control::{
    GetPullRequestInput, InstallationUpsert, ListPullRequestsInput, RegisterInstallationInput,
    RegisterRepositoriesInput, RepositoryRef, RepositoryUpsert, StoredInstallation,
    StoredRepository, VcContext, VcError, VersionControl, VersionControlContexts,
    VersionControlStore,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/version_control.json");
const CONN_HOST: &str = "gitlab.example.com";

type Log = Rc<RefCell<Vec<Value>>>;

/// Answers the one GitLab request a case expects and records every request sent.
#[derive(Default)]
struct FakeGitLab {
    reply: RefCell<Option<HttpResponse>>,
    sent: RefCell<Vec<Value>>,
}

impl HttpTransport for FakeGitLab {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        self.sent
            .borrow_mut()
            .push(json!({ "method": request.method, "url": request.url }));
        self.reply
            .borrow_mut()
            .take()
            .ok_or_else(|| "unexpected GitLab request".to_owned())
    }
}

/// Resolves every connection to the same instance, recording the host it was asked for.
struct FakeContexts<'t> {
    gitlab: &'t FakeGitLab,
    log: Log,
    web_base_url: Option<String>,
    repo_token: Option<String>,
}

impl VersionControlContexts for FakeContexts<'_> {
    fn context_for(
        &self,
        connection: &Value,
        stored_host: Option<&str>,
    ) -> Result<VcContext<'_>, VcError> {
        self.log
            .borrow_mut()
            .push(json!({ "kind": "context", "connection": connection, "host": stored_host }));
        let base = format!("https://{CONN_HOST}");
        let api = GitLabApiClient::direct(&base, "tok-1", self.gitlab)
            .map_err(|error| VcError::plain(error.to_string()))?;
        let token = self.repo_token.clone();
        Ok(VcContext {
            host: CONN_HOST.to_owned(),
            connection: connection.clone(),
            web_base_url: self.web_base_url.clone(),
            api,
            repository_access_token: token.map(|token| {
                Box::new(move || Ok(token.clone())) as Box<dyn Fn() -> Result<String, VcError> + '_>
            }),
        })
    }
}

/// Storage that serves the case's stored rows and records each call with its arguments.
struct FakeStore {
    log: Log,
    existing: Option<StoredInstallation>,
    installation: Option<StoredInstallation>,
    repository: Option<StoredRepository>,
}

impl FakeStore {
    fn record(&self, kind: &str, args: Value) {
        self.log
            .borrow_mut()
            .push(json!({ "kind": kind, "args": args }));
    }
}

fn to_args<T: serde::Serialize>(value: &T) -> Result<Value, VcError> {
    serde_json::to_value(value).map_err(|error| VcError::plain(error.to_string()))
}

impl VersionControlStore for FakeStore {
    fn find_installation_by_external_id(
        &self,
        org_id: &str,
        external_id: &str,
    ) -> Result<Option<StoredInstallation>, VcError> {
        self.record(
            "installations.findByExternalId",
            json!({ "orgId": org_id, "externalId": external_id }),
        );
        Ok(self.existing.clone())
    }

    fn upsert_installation(&self, input: &InstallationUpsert) -> Result<Value, VcError> {
        let args = to_args(input)?;
        self.record("installations.upsert", args.clone());
        Ok(json!({ "echo": args }))
    }

    fn get_installation(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<StoredInstallation>, VcError> {
        self.record("installations.get", json!({ "orgId": org_id, "id": id }));
        Ok(self.installation.clone())
    }

    fn get_repository(&self, org_id: &str, id: &str) -> Result<Option<StoredRepository>, VcError> {
        self.record("repositories.get", json!({ "orgId": org_id, "id": id }));
        Ok(self.repository.clone())
    }

    fn upsert_repository(&self, org_id: &str, input: &RepositoryUpsert) -> Result<Value, VcError> {
        let args = json!({ "orgId": org_id, "input": to_args(input)? });
        self.record("repositories.upsert", args.clone());
        Ok(json!({ "echo": args }))
    }
}

fn input<T: DeserializeOwned>(case: &Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(case["input"].clone())
}

fn stored<T: DeserializeOwned>(case: &Value, key: &str) -> Result<Option<T>, serde_json::Error> {
    match &case["storage"][key] {
        Value::Null => Ok(None),
        value => serde_json::from_value(value.clone()).map(Some),
    }
}

fn dispatch(vc: &VersionControl<'_>, case: &Value) -> Result<Value, Box<dyn Error>> {
    let result = match case["op"].as_str().ok_or("case names no op")? {
        "listPullRequests" => vc.list_pull_requests(&input::<ListPullRequestsInput>(case)?),
        "getPullRequest" => vc.get_pull_request(&input::<GetPullRequestInput>(case)?),
        "registerInstallation" => {
            vc.register_installation(&input::<RegisterInstallationInput>(case)?)
        }
        "registerRepositories" => {
            vc.register_repositories(&input::<RegisterRepositoriesInput>(case)?)
        }
        "getRepositoryTarget" => vc.get_repository_target(&input::<RepositoryRef>(case)?),
        "getRepositoryAccess" => vc.get_repository_access(&input::<RepositoryRef>(case)?),
        other => return Err(format!("fixture names an unknown op: {other}").into()),
    };
    Ok(match result {
        Ok(value) => json!({ "kind": "value", "value": value }),
        Err(error) => json!({ "kind": "error", "message": error.message, "status": error.status }),
    })
}

/// Runs one captured case and returns the same `{requests, log, outcome}` shape the capture wrote.
fn run_case(case: &Value) -> Result<Value, Box<dyn Error>> {
    let gitlab = FakeGitLab::default();
    if let Some(reply) = case["gitlab"].as_object() {
        let status = u16::try_from(reply["status"].as_u64().ok_or("reply has no status")?)?;
        *gitlab.reply.borrow_mut() = Some(HttpResponse {
            status,
            body: reply["body"].to_string(),
        });
    }
    let log: Log = Rc::default();
    let contexts = FakeContexts {
        gitlab: &gitlab,
        log: log.clone(),
        web_base_url: case["webBaseUrl"].as_str().map(str::to_owned),
        repo_token: case["repoToken"].as_str().map(str::to_owned),
    };
    let store = FakeStore {
        log: log.clone(),
        existing: stored(case, "existing")?,
        installation: stored(case, "installation")?,
        repository: stored(case, "repository")?,
    };
    let vc = VersionControl::new(&contexts, &store);
    let outcome = dispatch(&vc, case)?;
    let log = log.borrow().clone();
    Ok(json!({ "requests": gitlab.sent.borrow().clone(), "log": log, "outcome": outcome }))
}

#[test]
fn version_control_replays_js_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let ops = fixture.as_object().ok_or("fixture is keyed by op")?;
    for cases in ops.values() {
        for case in cases.as_array().ok_or("op holds a case list")? {
            let expected = json!({
                "requests": case["requests"],
                "log": case["log"],
                "outcome": case["outcome"],
            });
            assert_eq!(run_case(case)?, expected, "case {}", case["name"]);
        }
    }
    Ok(())
}
