//! Replays `fixtures/session_subscriptions.json`, captured from the original
//! `session-subscriptions.js` against recording ports (see `rust/MAP.md`,
//! "factory-gitlab capture method").
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::collections::HashMap;
use std::error::Error;
use std::fmt::Display;

use factory_gitlab::session_subscriptions::{
    Connection, Controller, Installation, MergeRequest, ParsedMergeRequestUrl, ProjectRepository,
    PullRequest, Repository, RepositoryTarget, SUBSCRIBE_TOOL, SUBSCRIBE_TOOL_DESCRIPTION,
    SessionInfo, SessionRequest, SessionResult, SourceControlStorage, SubscriptionPorts,
    SubscriptionSource, ToolCall, ToolOutput, UNSUBSCRIBE_TOOL, UNSUBSCRIBE_TOOL_DESCRIPTION,
    VersionControl, parse_created_merge_request, parse_merge_request_url, run_subscribe_tool,
    run_unsubscribe_tool, subscribe_current_session_to_merge_request, subscription_tools_offered,
    unsubscribe_current_session_from_merge_request,
};
use factory_gitlab::subscriptions::{
    GitLabId, Subscription, SubscriptionData, SubscriptionFields, SubscriptionStore,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/session_subscriptions.json");

/// Port calls as `(method, args)`, in the order the original issued them.
type CallLog = Vec<(String, Vec<Value>)>;
/// Observed outcome: a JSON value (`Ok(Value::Null)` is `undefined`), or an error message.
type Reply = Result<Value, String>;
type Ports<'a> = SubscriptionPorts<'a, Fake<'a>, Fake<'a>, Fake<'a>>;

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    op: String,
    input: Value,
    session: Option<SessionJson>,
    world: WorldJson,
    result: Outcome,
    calls: Vec<Call>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Outcome {
    Undefined,
    Value { value: Value },
    Error { message: String },
}

#[derive(Deserialize)]
struct Call {
    method: String,
    args: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionJson {
    org_id: Option<String>,
    user_id: Option<String>,
    workos_id: Option<String>,
    controller: Option<ControllerJson>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControllerJson {
    thread_id: Option<String>,
    session_id: String,
    session: SessionInfoJson,
    state: StateJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfoJson {
    id: String,
    owner_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateJson {
    factory_project_id: Option<String>,
    project_repository_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorldJson {
    source_control: bool,
    sessions: HashMap<String, SessionRowJson>,
    project_repositories: HashMap<String, ProjectRepositoryJson>,
    connections: HashMap<String, ConnectionJson>,
    repositories: HashMap<String, RepositoryJson>,
    installations: HashMap<String, InstallationJson>,
    repository_target: Option<RepositoryTargetJson>,
    pull_request: Option<PullRequestJson>,
    rows: Vec<RowJson>,
    fail: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRowJson {
    project_repository_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectRepositoryJson {
    id: String,
    connection_id: String,
    repository_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionJson {
    id: String,
    integration_id: String,
    installation_id: String,
    factory_project_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryJson {
    id: String,
    external_id: GitLabId,
    slug: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallationJson {
    id: String,
    external_id: String,
    provider_metadata: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryTargetJson {
    provider: String,
    project_id: GitLabId,
}

#[derive(Deserialize)]
struct PullRequestJson {
    url: String,
}

/// A stored row as the fixture records it. The fixture keeps only the `data`
/// keys the original's test read, so `data` stays partial here.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowJson {
    id: String,
    org_id: String,
    target_key: String,
    session_id: Option<String>,
    resource_id: String,
    thread_id: String,
    status: String,
    data: Map<String, Value>,
}

impl RowJson {
    /// Builds the stored row. The module reads only the key fields filtered on
    /// below; `data` fields the fixture omits are never read, so they take
    /// inert defaults.
    fn subscription(&self) -> Subscription {
        let text = |key: &str| {
            self.data
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Subscription {
            id: self.id.clone(),
            fields: SubscriptionFields {
                org_id: self.org_id.clone(),
                target_key: self.target_key.clone(),
                session_id: self.session_id.clone(),
                resource_id: self.resource_id.clone(),
                thread_id: self.thread_id.clone(),
                status: self.status.clone(),
                data: SubscriptionData {
                    host: text("host"),
                    project_id: GitLabId::Number(0),
                    project_path: text("projectPath"),
                    project_repository_id: text("projectRepositoryId"),
                    installation_external_id: text("installationExternalId"),
                    change_request_id: GitLabId::Number(0),
                    owner_id: text("ownerId"),
                    source: text("source"),
                    subscribed_by_user_id: None,
                },
            },
        }
    }
}

/// Recording ports over one world. Every call is logged before its failure
/// check, as the original's recorder does, so the log includes failed calls.
struct Fake<'a> {
    world: &'a WorldJson,
    log: &'a Mutex<CallLog>,
}

impl Fake<'_> {
    fn record(&self, method: &str, args: Vec<Value>) -> Result<(), String> {
        self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((method.to_owned(), args));
        if self.world.fail.as_deref() == Some(method) {
            return Err(format!("{method} failed"));
        }
        Ok(())
    }

    fn rows_matching(&self, keep: impl Fn(&Subscription) -> bool) -> Vec<Subscription> {
        self.world
            .rows
            .iter()
            .map(RowJson::subscription)
            .filter(|row| keep(row))
            .collect()
    }
}

impl SourceControlStorage for Fake<'_> {
    type Error = String;

    async fn session_project_repository_id(&self, session_id: &str) -> Result<Option<String>, String> {
        self.record("sessions.getBySessionId", vec![json!(session_id)])?;
        Ok(self
            .world
            .sessions
            .get(session_id)
            .and_then(|row| row.project_repository_id.clone()))
    }

    async fn project_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<ProjectRepository>, String> {
        self.record(
            "projectRepositories.get",
            vec![json!({"orgId": org_id, "id": id})],
        )?;
        Ok(self
            .world
            .project_repositories
            .get(id)
            .map(|row| ProjectRepository {
                id: row.id.clone(),
                connection_id: row.connection_id.clone(),
                repository_id: row.repository_id.clone(),
            }))
    }

    async fn connection(&self, org_id: &str, id: &str) -> Result<Option<Connection>, String> {
        self.record("connections.get", vec![json!({"orgId": org_id, "id": id})])?;
        Ok(self.world.connections.get(id).map(|row| Connection {
            id: row.id.clone(),
            integration_id: row.integration_id.clone(),
            installation_id: row.installation_id.clone(),
            factory_project_id: row.factory_project_id.clone(),
        }))
    }

    async fn repository(&self, org_id: &str, id: &str) -> Result<Option<Repository>, String> {
        self.record("repositories.get", vec![json!({"orgId": org_id, "id": id})])?;
        Ok(self.world.repositories.get(id).map(|row| Repository {
            id: row.id.clone(),
            external_id: row.external_id.clone(),
            slug: row.slug.clone(),
        }))
    }

    async fn installation(&self, org_id: &str, id: &str) -> Result<Option<Installation>, String> {
        self.record(
            "installations.get",
            vec![json!({"orgId": org_id, "id": id})],
        )?;
        Ok(self.world.installations.get(id).map(|row| Installation {
            id: row.id.clone(),
            external_id: row.external_id.clone(),
            provider_metadata_host: row
                .provider_metadata
                .as_ref()
                .and_then(|meta| meta.get("host"))
                .cloned()
                .unwrap_or(Value::Null),
        }))
    }
}

impl VersionControl for Fake<'_> {
    type Error = String;

    async fn repository_target(
        &self,
        org_id: &str,
        repository_id: &str,
    ) -> Result<RepositoryTarget, String> {
        self.record(
            "versionControl.getRepositoryTarget",
            vec![json!({"orgId": org_id, "repositoryId": repository_id})],
        )?;
        let target = self
            .world
            .repository_target
            .as_ref()
            .ok_or_else(|| "world has no repositoryTarget".to_owned())?;
        Ok(RepositoryTarget {
            provider: target.provider.clone(),
            project_id: target.project_id.clone(),
        })
    }

    async fn pull_request(
        &self,
        target: &RepositoryTarget,
        pull_request_id: &str,
    ) -> Result<Option<PullRequest>, String> {
        self.record(
            "versionControl.getPullRequest",
            vec![json!({
                "provider": target.provider,
                "projectId": target.project_id,
                "pullRequestId": pull_request_id,
            })],
        )?;
        Ok(self.world.pull_request.as_ref().map(|pr| PullRequest {
            url: pr.url.clone(),
        }))
    }
}

impl SubscriptionStore for Fake<'_> {
    type Error = String;

    async fn list_by_target(&self, target_key: &str) -> Result<Vec<Subscription>, String> {
        self.record("listByTarget", vec![json!(target_key)])?;
        Ok(self.rows_matching(|row| row.fields.target_key == target_key))
    }

    async fn list_by_session(&self, session_id: Option<&str>) -> Result<Vec<Subscription>, String> {
        self.record("listBySession", vec![json!(session_id)])?;
        Ok(self.rows_matching(|row| row.fields.session_id.as_deref() == session_id))
    }

    async fn list_by_thread(
        &self,
        resource_id: &str,
        thread_id: &str,
    ) -> Result<Vec<Subscription>, String> {
        self.record("listByThread", vec![json!(resource_id), json!(thread_id)])?;
        Ok(self.rows_matching(|row| {
            row.fields.resource_id == resource_id && row.fields.thread_id == thread_id
        }))
    }

    async fn create(&self, fields: SubscriptionFields) -> Result<Subscription, String> {
        self.record(
            "create",
            vec![serde_json::to_value(&fields).map_err(|e| e.to_string())?],
        )?;
        Ok(Subscription {
            id: "created-1".to_owned(),
            fields,
        })
    }

    async fn update_status(&self, id: &str, status: &str) -> Result<(), String> {
        self.record("updateStatus", vec![json!(id), json!(status)])
    }

    async fn delete(&self, id: &str) -> Result<(), String> {
        self.record("delete", vec![json!(id)])
    }
}

/// Builds the request context the caller supplies: identity fields pass
/// through as-is, and an absent session has no identity or controller.
fn session_request(session: Option<&SessionJson>) -> SessionRequest {
    let Some(session) = session else {
        return SessionRequest {
            org_id: None,
            user_id: None,
            controller: None,
        };
    };
    SessionRequest {
        org_id: session.org_id.clone(),
        user_id: session
            .workos_id
            .clone()
            .or_else(|| session.user_id.clone()),
        controller: session.controller.as_ref().map(|c| Controller {
            thread_id: c.thread_id.clone(),
            factory_project_id: c.state.factory_project_id.clone(),
            project_repository_id: c.state.project_repository_id.clone(),
            session_id: c.session_id.clone(),
            session: SessionInfo {
                id: c.session.id.clone(),
                owner_id: c.session.owner_id.clone(),
            },
        }),
    }
}

/// Drives a port future to completion on a single-thread runtime with the timer
/// enabled, as the sender-permission timeout requires.
fn block_on<F: Future>(future: F) -> Result<F::Output, std::io::Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    Ok(runtime.block_on(future))
}
/// Serializes a port result. `None` serializes to `null`, the `undefined` outcome.
fn value_reply<T: Serialize, E: Display>(result: SessionResult<T, E>) -> Reply {
    match result {
        Ok(value) => serde_json::to_value(value).map_err(|e| e.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// The tool envelope. A rejection is `{ error: true }`; zod's message text is
/// an open dependency and is not compared.
fn tool_reply<E: Display>(result: SessionResult<ToolCall<ToolOutput>, E>) -> Reply {
    match result {
        Ok(ToolCall::Rejected) => Ok(json!({ "error": true })),
        Ok(ToolCall::Executed(output)) => Ok(json!({
            "subscribed": output.subscribed,
            "mergeRequestIid": output.merge_request_iid,
        })),
        Err(error) => Err(error.to_string()),
    }
}

/// The `{ kind, value | message }` wrapper the original's `outcome` helper adds.
fn outcome_json(reply: Reply) -> Value {
    match reply {
        Ok(value) => json!({ "kind": "value", "value": value }),
        Err(message) => json!({ "kind": "error", "message": message }),
    }
}

fn merge_request_of(value: &Value) -> Result<MergeRequest, Box<dyn Error>> {
    match value {
        Value::Number(number) => {
            Ok(MergeRequest::Iid(number.as_u64().ok_or(
                "fixture mergeRequest is not an unsigned integer",
            )?))
        }
        Value::String(text) => Ok(MergeRequest::Reference(text.clone())),
        other => Err(format!("fixture mergeRequest is {other}").into()),
    }
}

fn source_of(value: &Value) -> Result<SubscriptionSource, Box<dyn Error>> {
    match value.as_str() {
        Some("explicit-tool") => Ok(SubscriptionSource::ExplicitTool),
        Some("auto-create-change-request") => Ok(SubscriptionSource::AutoCreateChangeRequest),
        _ => Err(format!("fixture source is {value}").into()),
    }
}

/// The `createGitLabSubscriptionTools` result: keys and descriptions when the
/// tools are offered, and each tool's outcome when executed.
fn tools_value(case: &Case, request: &SessionRequest, ports: &Ports<'_>) -> Result<Value, Box<dyn Error>> {
    if !subscription_tools_offered(request) {
        return Ok(json!({ "keys": [], "descriptions": {}, "subscribe": null, "unsubscribe": null }));
    }
    let subscribe = outcome_json(tool_reply(block_on(run_subscribe_tool(
        request,
        &case.input,
        ports,
    ))?));
    let unsubscribe = outcome_json(tool_reply(block_on(run_unsubscribe_tool(
        request,
        &case.input,
        ports.storage,
        ports.store,
    ))?));
    Ok(json!({
        "keys": [SUBSCRIBE_TOOL, UNSUBSCRIBE_TOOL],
        "descriptions": {
            (SUBSCRIBE_TOOL): { "id": SUBSCRIBE_TOOL, "description": SUBSCRIBE_TOOL_DESCRIPTION },
            (UNSUBSCRIBE_TOOL): { "id": UNSUBSCRIBE_TOOL, "description": UNSUBSCRIBE_TOOL_DESCRIPTION },
        },
        "subscribe": subscribe,
        "unsubscribe": unsubscribe,
    }))
}

/// Dispatches one case to the module function it exercises.
fn dispatch(
    case: &Case,
    request: &SessionRequest,
    ports: &Ports<'_>,
) -> Result<Reply, Box<dyn Error>> {
    let reply = match case.op.as_str() {
        "parseUrl" => {
            let text = case.input.as_str().ok_or("fixture input is not a string")?;
            Ok(parse_merge_request_url(text).map_or(Value::Null, |parsed: ParsedMergeRequestUrl| {
                json!({ "host": parsed.host, "projectPath": parsed.project_path, "iid": parsed.iid })
            }))
        }
        "parseCreated" => {
            Ok(parse_created_merge_request(&case.input).map_or(Value::Null, Value::String))
        }
        "subscribe" => {
            let mr = merge_request_of(&case.input["mergeRequest"])?;
            let source = source_of(&case.input["source"])?;
            value_reply(block_on(subscribe_current_session_to_merge_request(
                request, &mr, source, ports,
            ))?)
        }
        "unsubscribe" => {
            let mr = merge_request_of(&case.input["mergeRequest"])?;
            value_reply(block_on(unsubscribe_current_session_from_merge_request(
                request,
                &mr,
                ports.storage,
                ports.store,
            ))?)
        }
        "tools" => Ok(tools_value(case, request, ports)?),
        "schema" => tool_reply(block_on(run_subscribe_tool(
            request,
            &json!({ "mergeRequest": case.input }),
            ports,
        ))?),
        other => return Err(format!("unknown op {other}").into()),
    };
    Ok(reply)
}

/// Runs one case against a fresh world and returns the outcome and port calls.
fn run(case: &Case) -> Result<(Reply, CallLog), Box<dyn Error>> {
    let log = Mutex::new(CallLog::new());
    let fake = Fake {
        world: &case.world,
        log: &log,
    };
    let ports = SubscriptionPorts {
        storage: case.world.source_control.then_some(&fake),
        version_control: &fake,
        store: &fake,
    };
    let request = session_request(case.session.as_ref());
    let reply = dispatch(case, &request, &ports)?;
    Ok((
        reply,
        log.into_inner().unwrap_or_else(PoisonError::into_inner),
    ))
}

/// Replaces a rejection envelope with `{ error: true }` at every depth, so only
/// the marker is compared.
fn normalize(value: &Value) -> Value {
    match value {
        Value::Object(map) if map.get("error") == Some(&Value::Bool(true)) => {
            json!({ "error": true })
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), normalize(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
        other => other.clone(),
    }
}

#[test]
fn session_subscriptions_match_original_capture() -> Result<(), Box<dyn Error>> {
    let fixture: Fixture = serde_json::from_str(FIXTURE)?;
    for case in &fixture.cases {
        let (reply, calls) = run(case)?;
        match (&case.result, &reply) {
            (Outcome::Undefined, Ok(Value::Null)) => {}
            (Outcome::Value { value }, Ok(actual)) => {
                assert_eq!(actual, &normalize(value), "{}: outcome", case.name);
            }
            (Outcome::Error { message }, Err(actual)) => {
                assert_eq!(actual, message, "{}: error", case.name);
            }
            _ => return Err(format!("{}: outcome mismatch: {reply:?}", case.name).into()),
        }
        let expected: CallLog = case
            .calls
            .iter()
            .map(|call| (call.method.clone(), call.args.clone()))
            .collect();
        assert_eq!(calls, expected, "{}: port calls", case.name);
    }
    Ok(())
}
