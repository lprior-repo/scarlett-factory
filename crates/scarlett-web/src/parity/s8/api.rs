use std::fmt;

use gloo_net::http::{Method, Request, RequestBuilder, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

pub fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

pub const AUTOMATIONS: &str = "/api/v1/automations";
pub const ENVIRONMENTS: &str = "/api/v1/environments";
pub const SCHEDULES: &str = "/api/schedules";

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct GitTarget {
    pub kind: String,
    pub repo: String,
    pub branch: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub sha: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunTarget {
    pub kind: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub sha: Option<String>,
}

impl RunTarget {
    pub fn git(&self) -> Option<GitTarget> {
        (self.kind == "git" && self.repo.is_some() && self.branch.is_some()).then(|| GitTarget {
            kind: self.kind.clone(),
            repo: self.repo.clone().unwrap_or_default(),
            branch: self.branch.clone().unwrap_or_default(),
            tag: self.tag.clone(),
            sha: self.sha.clone(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WorkflowSource {
    pub repo: String,
    pub branch: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub sha: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum AutomationTrigger {
    #[serde(rename = "api")]
    Api { id: String, enabled: bool },
    #[serde(rename = "schedule")]
    Schedule {
        id: String,
        enabled: bool,
        expression: String,
    },
}

impl AutomationTrigger {
    pub fn id(&self) -> &str {
        match self {
            Self::Api { id, .. } | Self::Schedule { id, .. } => id,
        }
    }

    pub fn enabled(&self) -> bool {
        match self {
            Self::Api { enabled, .. } | Self::Schedule { enabled, .. } => *enabled,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        match self {
            Self::Api {
                enabled: current, ..
            }
            | Self::Schedule {
                enabled: current, ..
            } => {
                *current = enabled;
            }
        }
    }

    pub fn schedule(&self) -> Option<(&str, bool, &str)> {
        match self {
            Self::Schedule {
                id,
                enabled,
                expression,
            } => Some((id, *enabled, expression)),
            Self::Api { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Automation {
    pub id: String,
    pub revision: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    pub target: RunTarget,
    pub workflow: String,
    #[serde(default)]
    pub workflow_source: Option<WorkflowSource>,
    #[serde(default)]
    pub triggers: Vec<AutomationTrigger>,
}

impl Automation {
    pub fn schedules(&self) -> impl Iterator<Item = &AutomationTrigger> {
        self.triggers
            .iter()
            .filter(|trigger| matches!(trigger, AutomationTrigger::Schedule { .. }))
    }

    pub fn api_enabled(&self) -> bool {
        self.triggers
            .iter()
            .any(|trigger| matches!(trigger, AutomationTrigger::Api { enabled: true, .. }))
    }

    pub fn repository(&self) -> String {
        self.target
            .git()
            .map(|target| target.repo)
            .unwrap_or_else(|| "Unsupported target".to_owned())
    }

    pub fn source_summary(&self) -> String {
        let Some(source) = &self.workflow_source else {
            return "run target checkout".to_owned();
        };
        if let Some(sha) = &source.sha {
            format!("{} · commit {}", source.repo, sha)
        } else if let Some(tag) = &source.tag {
            format!("{} · tag {}", source.repo, tag)
        } else {
            format!("{} · branch {}", source.repo, source.branch)
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        self.name.to_lowercase().contains(&query)
            || self.workflow.to_lowercase().contains(&query)
            || self.repository().to_lowercase().contains(&query)
            || self.source_summary().to_lowercase().contains(&query)
    }

    pub fn replacement(&self) -> AutomationInput {
        AutomationInput::from_automation(self)
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct GitTargetInput {
    pub kind: &'static str,
    pub repo: String,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct WorkflowSourceInput {
    pub repo: String,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ApiTriggerInput {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScheduleTriggerInput {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub enabled: bool,
    pub expression: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(untagged)]
pub enum TriggerInput {
    Api(ApiTriggerInput),
    Schedule(ScheduleTriggerInput),
}

impl From<&AutomationTrigger> for TriggerInput {
    fn from(trigger: &AutomationTrigger) -> Self {
        match trigger {
            AutomationTrigger::Api { id, enabled } => Self::Api(ApiTriggerInput {
                id: id.clone(),
                kind: "api",
                enabled: *enabled,
            }),
            AutomationTrigger::Schedule {
                id,
                enabled,
                expression,
            } => Self::Schedule(ScheduleTriggerInput {
                id: id.clone(),
                kind: "schedule",
                enabled: *enabled,
                expression: expression.clone(),
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AutomationInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub environment_id: String,
    pub target: GitTargetInput,
    pub workflow: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_source: Option<WorkflowSourceInput>,
    pub triggers: Vec<TriggerInput>,
}

impl AutomationInput {
    pub fn from_automation(automation: &Automation) -> Self {
        let target = automation.target.git().unwrap_or(GitTarget {
            kind: "git".into(),
            repo: String::new(),
            branch: "main".into(),
            tag: None,
            sha: None,
        });
        Self {
            id: Some(automation.id.clone()),
            name: automation.name.clone(),
            description: automation.description.clone(),
            environment_id: automation.environment_id.clone().unwrap_or_default(),
            target: GitTargetInput {
                kind: "git",
                repo: target.repo,
                branch: target.branch,
                tag: target.tag,
                sha: target.sha.map(|sha| sha.to_lowercase()),
            },
            workflow: automation.workflow.clone(),
            workflow_source: automation.workflow_source.as_ref().map(|source| {
                WorkflowSourceInput {
                    repo: source.repo.clone(),
                    branch: source.branch.clone(),
                    tag: source.tag.clone(),
                    sha: source.sha.as_ref().map(|sha| sha.to_lowercase()),
                }
            }),
            triggers: automation.triggers.iter().map(TriggerInput::from).collect(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Environment {
    pub id: String,
    pub provider: String,
}

impl Environment {
    pub fn compatible(&self) -> bool {
        self.provider != "local"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestError {
    pub status: Option<u16>,
    pub message: String,
}

impl fmt::Display for RequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<gloo_net::Error> for RequestError {
    fn from(error: gloo_net::Error) -> Self {
        Self {
            status: None,
            message: error.to_string(),
        }
    }
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, RequestError> {
    let status = response.status();
    if response.ok() {
        return response.json().await.map_err(|error| RequestError {
            status: Some(status),
            message: error.to_string(),
        });
    }
    let body = response.json::<Value>().await.ok();
    let message = body.as_ref().and_then(|body| {
        body.get("errors")
            .and_then(Value::as_array)
            .and_then(|errors| errors.first())
            .and_then(|error| error.get("detail"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                body.get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| body.get("error").and_then(Value::as_str).map(str::to_owned))
    });
    Err(RequestError {
        status: Some(status),
        message: message.unwrap_or_else(|| format!("Request failed ({status})")),
    })
}

fn request(project_id: &str, url: &str, method: Method) -> RequestBuilder {
    let request = match method {
        Method::GET => Request::get(url),
        Method::POST => Request::post(url),
        Method::PUT => Request::put(url),
        Method::DELETE => Request::delete(url),
        _ => Request::get(url),
    };
    request
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
}

async fn send<T: DeserializeOwned>(builder: RequestBuilder) -> Result<T, RequestError> {
    decode(builder.send().await.map_err(|error| RequestError {
        status: None,
        message: error.to_string(),
    })?)
    .await
}

pub async fn automations(project_id: &str) -> Result<Vec<Automation>, RequestError> {
    #[derive(Deserialize)]
    struct Envelope {
        data: Vec<Automation>,
    }
    Ok(
        send::<Envelope>(request(project_id, AUTOMATIONS, Method::GET))
            .await?
            .data,
    )
}

pub async fn automation(project_id: &str, id: &str) -> Result<Automation, RequestError> {
    send(request(
        project_id,
        &format!("{AUTOMATIONS}/{}", encode(id)),
        Method::GET,
    ))
    .await
}

pub async fn run(project_id: &str, id: &str) -> Result<AutomationRun, RequestError> {
    send(request(
        project_id,
        &format!("/api/v1/runs/{}", encode(id)),
        Method::GET,
    ))
    .await
}

pub async fn run_state(project_id: &str, id: &str) -> Result<Value, RequestError> {
    send(request(
        project_id,
        &format!("/api/v1/runs/{}/state", encode(id)),
        Method::GET,
    ))
    .await
}

pub async fn run_settings(project_id: &str, id: &str) -> Result<Value, RequestError> {
    send(request(
        project_id,
        &format!("/api/v1/runs/{}/settings", encode(id)),
        Method::GET,
    ))
    .await
}

pub async fn create_automation(
    project_id: &str,
    input: &AutomationInput,
) -> Result<Automation, RequestError> {
    let response = request(project_id, AUTOMATIONS, Method::POST)
        .json(input)
        .map_err(|error| RequestError {
            status: None,
            message: error.to_string(),
        })?
        .send()
        .await
        .map_err(|error| RequestError {
            status: None,
            message: error.to_string(),
        })?;
    decode(response).await
}

pub async fn replace_automation(
    project_id: &str,
    id: &str,
    revision: &str,
    input: &AutomationInput,
) -> Result<Automation, RequestError> {
    let mut input = input.clone();
    input.id = None;
    let response = request(
        project_id,
        &format!("{AUTOMATIONS}/{}", encode(id)),
        Method::PUT,
    )
    .header("if-match", revision)
    .json(&input)
    .map_err(|error| RequestError {
        status: None,
        message: error.to_string(),
    })?
    .send()
    .await
    .map_err(|error| RequestError {
        status: None,
        message: error.to_string(),
    })?;
    decode(response).await
}

pub async fn delete_automation(
    project_id: &str,
    id: &str,
    revision: &str,
) -> Result<(), RequestError> {
    let response = request(
        project_id,
        &format!("{AUTOMATIONS}/{}", encode(id)),
        Method::DELETE,
    )
    .header("if-match", revision)
    .send()
    .await
    .map_err(|error| RequestError {
        status: None,
        message: error.to_string(),
    })?;
    if response.ok() {
        Ok(())
    } else {
        decode::<Value>(response).await.map(|_| ())
    }
}

#[derive(Deserialize)]
struct RunId {
    id: String,
}

pub async fn create_automation_run(project_id: &str, id: &str) -> Result<String, RequestError> {
    Ok(send::<RunId>(request(
        project_id,
        &format!("{AUTOMATIONS}/{}/runs", encode(id)),
        Method::POST,
    ))
    .await?
    .id)
}

#[derive(Deserialize)]
struct Environments {
    data: Vec<Environment>,
}

pub async fn environments(project_id: &str) -> Result<Vec<Environment>, RequestError> {
    Ok(
        send::<Environments>(request(project_id, ENVIRONMENTS, Method::GET))
            .await?
            .data,
    )
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLastRun {
    pub id: Option<String>,
    pub run_id: Option<String>,
    pub status: String,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub run_at: Option<i64>,
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub end_at: Option<i64>,
    #[serde(default)]
    pub timezone: Option<String>,
    pub status: String,
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub next_fire_at: Option<i64>,
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub last_fire_at: Option<i64>,
    #[serde(default)]
    pub last_run: Option<ScheduleLastRun>,
}

impl Schedule {
    pub fn target(&self) -> &str {
        self.workflow_id
            .as_deref()
            .or(self.agent_id.as_deref())
            .unwrap_or("")
    }

    pub fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        self.id.to_lowercase().contains(&query) || self.target().to_lowercase().contains(&query)
    }
}

#[derive(Deserialize)]
struct ScheduleList {
    schedules: Vec<Schedule>,
}

pub async fn schedules(
    project_id: &str,
    workflow_id: Option<&str>,
) -> Result<Vec<Schedule>, RequestError> {
    let path = match workflow_id {
        Some(id) => format!("{SCHEDULES}?workflowId={}", encode(id)),
        None => SCHEDULES.to_owned(),
    };
    Ok(
        send::<ScheduleList>(request(project_id, &path, Method::GET))
            .await?
            .schedules,
    )
}

pub async fn schedule(project_id: &str, id: &str) -> Result<Schedule, RequestError> {
    send(request(
        project_id,
        &format!("{SCHEDULES}/{}", encode(id)),
        Method::GET,
    ))
    .await
}

pub async fn schedule_action(
    project_id: &str,
    id: &str,
    action: &str,
) -> Result<Schedule, RequestError> {
    send(request(
        project_id,
        &format!("{SCHEDULES}/{}/{action}", encode(id)),
        Method::POST,
    ))
    .await
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleTriggerRun {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleTrigger {
    pub id: String,
    #[serde(default)]
    pub schedule_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(deserialize_with = "timestamp")]
    pub scheduled_fire_at: i64,
    #[serde(deserialize_with = "timestamp")]
    pub actual_fire_at: i64,
    pub outcome: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub run: Option<ScheduleTriggerRun>,
}

#[derive(Deserialize)]
struct TriggerList {
    triggers: Vec<ScheduleTrigger>,
}

pub async fn schedule_triggers(
    project_id: &str,
    id: &str,
    limit: u32,
) -> Result<Vec<ScheduleTrigger>, RequestError> {
    let path = format!("{SCHEDULES}/{}/triggers?limit={limit}", encode(id));
    Ok(send::<TriggerList>(request(project_id, &path, Method::GET))
        .await?
        .triggers)
}

fn timestamp<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    parse_timestamp(&value).ok_or_else(|| serde::de::Error::custom("expected a timestamp"))
}

fn optional_timestamp<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    parse_timestamp(&value).map(Some).ok_or_else(|| {
        serde::de::Error::custom("expected a millisecond timestamp or RFC3339 timestamp")
    })
}

fn parse_timestamp(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64)),
        Value::String(value) => value.parse().ok().or_else(|| {
            value
                .parse::<jiff::Timestamp>()
                .ok()
                .map(|date| date.as_millisecond())
        }),
        _ => None,
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AutomationRun {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub repository: Option<RunRepository>,
    #[serde(default)]
    pub sandbox: Option<Value>,
    pub lifecycle: RunLifecycle,
    pub timestamps: RunTimestamps,
    #[serde(default)]
    pub timing: Option<RunTiming>,
    #[serde(default)]
    pub size: Option<String>,
    pub workflow: RunWorkflow,
    #[serde(default)]
    pub diff: Option<RunDiff>,
    #[serde(default)]
    pub pull_request: Option<PullRequestLink>,
}

impl RunTimestamps {
    pub fn created_at_ms(&self) -> Option<i64> {
        parse_timestamp(&Value::String(self.created_at.clone()))
    }

    pub fn last_event_at_ms(&self) -> Option<i64> {
        self.last_event_at
            .as_ref()
            .and_then(|value| parse_timestamp(&Value::String(value.clone())))
    }
}

impl RunDiff {
    pub fn summary(&self) -> String {
        format!(
            "{} files · +{} −{}",
            self.files_changed, self.additions, self.deletions
        )
    }
}

impl AutomationRun {
    pub fn title(&self) -> &str {
        self.title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or("Untitled run")
    }

    pub fn repository(&self) -> String {
        self.repository
            .as_ref()
            .and_then(|repository| repository.name.as_deref())
            .unwrap_or("unknown")
            .to_owned()
    }

    pub fn repository_label(&self) -> String {
        self.repository()
            .rsplit('/')
            .next()
            .unwrap_or("unknown")
            .to_owned()
    }

    pub fn status(&self) -> &str {
        if self.lifecycle.archived {
            "archived"
        } else {
            &self.lifecycle.status.kind
        }
    }

    pub fn workflow(&self) -> &str {
        self.workflow
            .name
            .as_deref()
            .or(self.workflow.graph_name.as_deref())
            .or(self.workflow.slug.as_deref())
            .unwrap_or("unknown")
    }

    pub fn matches(&self, query: &str, status: &str, repo: &str) -> bool {
        let query = query.to_lowercase();
        (query.is_empty()
            || self.title().to_lowercase().contains(&query)
            || self.repository().to_lowercase().contains(&query)
            || self.status().to_lowercase().contains(&query)
            || self
                .pull_request
                .as_ref()
                .is_some_and(|pr| format!("#{}", pr.number).contains(&query)))
            && (status.is_empty() || status == "all" || self.status() == status)
            && (repo.is_empty()
                || repo == "all"
                || self.repository() == repo
                || self.repository_label() == repo)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunRepository {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub origin_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunLifecycle {
    pub status: RunStatus,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunStatus {
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunTimestamps {
    pub created_at: String,
    #[serde(default)]
    pub last_event_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunTiming {
    pub wall_time_ms: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunDiff {
    pub files_changed: u64,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PullRequestLink {
    pub number: u64,
    pub html_url: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunWorkflow {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub graph_name: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
}

#[derive(Deserialize)]
struct AutomationRunsEnvelope {
    data: Vec<AutomationRun>,
    #[serde(default)]
    meta: AutomationRunsMeta,
}

#[derive(Default, Deserialize)]
struct AutomationRunsMeta {
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    total: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct AutomationRuns {
    pub data: Vec<AutomationRun>,
    pub has_more: bool,
    pub total: Option<u64>,
}

pub async fn automation_runs(
    project_id: &str,
    id: &str,
    limit: u32,
    offset: u32,
) -> Result<AutomationRuns, RequestError> {
    let path = format!(
        "{AUTOMATIONS}/{}/runs?limit={limit}&offset={offset}",
        encode(id)
    );
    let envelope: AutomationRunsEnvelope = send(request(project_id, &path, Method::GET)).await?;
    Ok(AutomationRuns {
        data: envelope.data,
        has_more: envelope.meta.has_more,
        total: envelope.meta.total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn automation() -> Automation {
        serde_json::from_value(json!({
            "id": "fix-build",
            "revision": "abc",
            "name": "Fix Build",
            "description": null,
            "environment_id": "docker",
            "last_error": null,
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "workflow_source": null,
            "triggers": [
                {"id": "manual", "type": "api", "enabled": true},
                {"id": "nightly", "type": "schedule", "enabled": true, "expression": "0 9 * * *"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn automation_decodes_upstream_shapes_and_builds_if_match_replacement() {
        let replacement = automation().replacement();
        assert!(
            serde_json::to_value(replacement)
                .unwrap()
                .get("id")
                .is_some()
        );
        let record = automation();
        assert!(record.api_enabled());
        assert_eq!(record.schedules().count(), 1);
        assert_eq!(record.repository(), "acme/orders");
        assert_eq!(record.source_summary(), "run target checkout");
        assert!(record.matches("ORDERS"));
        let body = serde_json::to_value(record.replacement()).unwrap();
        assert_eq!(body["id"], "fix-build");
        assert_eq!(body["target"]["kind"], "git");
        assert_eq!(body["triggers"][1]["type"], "schedule");
        assert_eq!(body["triggers"][1]["expression"], "0 9 * * *");
    }

    #[test]
    fn schedules_decode_optional_mastra_fields_without_losing_identity() {
        let schedule: Schedule = serde_json::from_value(json!({
            "id": "deploy-nightly",
            "workflowId": "deploy",
            "cron": "0 9 * * *",
            "timezone": "UTC",
            "status": "active",
            "nextFireAt": 1000,
            "lastFireAt": 900,
            "lastRun": {"id": "run-1", "status": "succeeded", "durationMs": 1200}
        }))
        .unwrap();
        assert_eq!(schedule.target(), "deploy");
        assert_eq!(schedule.last_run.as_ref().unwrap().duration_ms, Some(1200));
        assert!(schedule.matches("DEPLOY"));
    }

    #[test]
    fn trigger_and_run_envelopes_decode_upstream_fields() {
        let triggers: TriggerList = serde_json::from_value(json!({"triggers": [{
            "id": "trigger-1", "scheduleId": "sched-1", "runId": "run-1",
            "scheduledFireAt": 1000, "actualFireAt": 1045000, "outcome": "published",
            "run": {"status": "running", "durationMs": 1200}
        }]}))
        .unwrap();
        assert_eq!(
            triggers.triggers[0].run.as_ref().unwrap().duration_ms,
            Some(1200)
        );
        let runs: AutomationRunsEnvelope = serde_json::from_value(json!({
            "data": [{"id": "run-1", "title": "Fix build", "lifecycle": {"status": {"kind": "succeeded"}, "archived": false},
                "timestamps": {"created_at": "2027-01-01T00:00:00Z"}, "workflow": {"name": "Patch"}}],
            "meta": {"has_more": false}
        })).unwrap();
        assert_eq!(runs.data[0].id, "run-1");
        assert!(!runs.meta.has_more);
    }

    #[test]
    fn timestamps_accept_mastra_numbers_and_iso_strings() {
        let schedule: Schedule = serde_json::from_value(json!({
            "id": "once", "status": "active", "nextFireAt": "2027-01-01T00:00:00.000Z",
            "runAt": "2027-01-01T00:00:00Z", "endAt": "2027-01-02T00:00:00Z"
        }))
        .unwrap();
        assert!(schedule.next_fire_at.is_some());
        assert_eq!(schedule.run_at, Some(1_798_761_600_000));
        assert_eq!(schedule.end_at, Some(1_798_848_000_000));
        let null_timestamp: Schedule = serde_json::from_value(json!({
            "id": "once", "status": "active", "runAt": null, "endAt": null
        }))
        .unwrap();
        assert_eq!(null_timestamp.run_at, None);
        assert_eq!(null_timestamp.end_at, None);
        let trigger: ScheduleTrigger = serde_json::from_value(json!({
            "id": "t", "scheduledFireAt": 1000, "actualFireAt": "1970-01-01T00:16:45.000Z", "outcome": "published"
        })).unwrap();
        assert_eq!(trigger.actual_fire_at, 1_005_000);
    }

    #[test]
    fn server_schedule_dto_uses_numeric_timestamps_and_strict_list_decoding() {
        let list: ScheduleList = serde_json::from_value(json!({"schedules": [{
            "id": "deploy-nightly", "workflowId": "deploy", "cron": "0 9 * * *",
            "runAt": 1_798_761_600_000_i64, "endAt": 1_798_848_000_000_i64,
            "timezone": "UTC", "status": "active", "nextFireAt": 1_798_761_600_000_i64,
            "lastFireAt": 1_798_758_000_000_i64,
            "lastRun": {"id": "run-1", "runId": "run-1", "status": "succeeded", "durationMs": 1200}
        }]}))
        .unwrap();
        let schedule = &list.schedules[0];
        assert_eq!(schedule.run_at, Some(1_798_761_600_000));
        assert_eq!(schedule.end_at, Some(1_798_848_000_000));
        assert_eq!(schedule.next_fire_at, Some(1_798_761_600_000));
        assert_eq!(schedule.last_fire_at, Some(1_798_758_000_000));

        let malformed = serde_json::from_value::<ScheduleList>(json!({"schedules": [
            {"id": "valid", "status": "active", "nextFireAt": 1000},
            {"id": "broken", "status": "active", "runAt": "not-a-timestamp"}
        ]}));
        assert!(
            malformed.is_err(),
            "a malformed real schedule field must reject the DTO"
        );
    }

    #[test]
    fn rfc3339_requires_an_offset() {
        assert!("2027-01-02T00:00:00Z".parse::<jiff::Timestamp>().is_ok());
        let naive: Result<Schedule, _> = serde_json::from_value(json!({
            "id": "once", "status": "active", "endAt": "2027-01-02T00:00:00"
        }));
        assert!(
            naive.is_err(),
            "naive ISO is not a contracted schedule timestamp"
        );
    }

    #[test]
    fn optional_timestamps_reject_malformed_values() {
        for malformed in [
            json!("not-a-timestamp"),
            json!("2027-99-01T00:00:00Z"),
            json!({}),
            json!([]),
            json!(true),
        ] {
            let result = serde_json::from_value::<Schedule>(json!({
                "id": "once", "status": "active", "runAt": malformed
            }));
            assert!(result.is_err(), "malformed runAt should fail: {malformed}");
        }
    }
}
