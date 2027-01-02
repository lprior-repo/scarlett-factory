use std::{
    fmt::{self, Display},
    future::Future,
};

use futures::future::join_all;
use gloo_net::http::{Method, RequestBuilder};
use serde::Deserialize;
use serde_json::{Value, json};

use super::model::{BlockBody, Draft};
use crate::api::encode;

pub(super) const AGENTS: &str = "/api/stored/agents";
pub(super) const PROMPTS: &str = "/api/stored/prompt-blocks";
pub(super) const MCP_CLIENTS: &str = "/api/stored/mcp-clients";
pub(super) const VERSION_PAGE: usize = 50;
const NOTHING_TO_PUBLISH: &str = "No draft changes to publish. Save a draft first.";
const EMPTY_PROMPT: &str = "This agent only references unpublished prompt blocks, so it would run with an empty prompt. Publish the referenced prompt blocks or add inline instructions before continuing.";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Verb {
    Get,
    Post,
    Patch,
    Delete,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Call {
    pub verb: Verb,
    pub url: String,
    pub body: Option<Value>,
}

impl Call {
    pub(crate) fn get(url: impl Into<String>) -> Self {
        Self {
            verb: Verb::Get,
            url: url.into(),
            body: None,
        }
    }

    pub(crate) fn send(verb: Verb, url: impl Into<String>, body: Value) -> Self {
        Self {
            verb,
            url: url.into(),
            body: Some(body),
        }
    }

    fn bare(verb: Verb, url: String) -> Self {
        Self {
            verb,
            url,
            body: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Failure {
    pub status: Option<u16>,
    pub message: String,
}

impl Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Failure {
    pub(crate) fn offline(detail: impl Display) -> Self {
        Self {
            status: None,
            message: format!("Connection lost ({detail}). Check your network and try again."),
        }
    }

    pub(crate) fn http(status: u16, body: &Value) -> Self {
        let error = body.get("error");
        let message = error
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .or_else(|| body.get("message").and_then(Value::as_str))
            .or_else(|| error.and_then(Value::as_str));
        let message = match message {
            Some(message) => message.to_owned(),
            None => match status {
                401 => "Your session has expired. Sign in again.".to_owned(),
                403 => "You do not have permission to do this.".to_owned(),
                _ => format!("The server returned HTTP {status}"),
            },
        };
        Self {
            status: Some(status),
            message,
        }
    }
}

pub(crate) trait Transport {
    fn send(&self, call: Call) -> impl Future<Output = Result<Value, Failure>>;
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Http {
    pub project: String,
}

impl Transport for Http {
    async fn send(&self, call: Call) -> Result<Value, Failure> {
        let (header_name, header_value) = crate::api::project_header(&self.project).map_err(|error| {
            Failure {
                status: Some(match error {
                    crate::api::ApiError::Http { status, .. } => status,
                    _ => 400,
                }),
                message: error.to_string(),
            }
        })?;
        let request = RequestBuilder::new(&call.url)
            .method(match call.verb {
                Verb::Get => Method::GET,
                Verb::Post => Method::POST,
                Verb::Patch => Method::PATCH,
                Verb::Delete => Method::DELETE,
            })
            .header("accept", "application/json")
            .header(header_name, header_value);
        let response = match &call.body {
            Some(body) => {
                request
                    .json(body)
                    .map_err(|error| Failure {
                        status: None,
                        message: error.to_string(),
                    })?
                    .send()
                    .await
            }
            None => request.send().await,
        }
        .map_err(Failure::offline)?;
        let text = response.text().await.map_err(Failure::offline)?;
        let body = serde_json::from_str(&text);
        if response.ok() {
            if text.is_empty() {
                return Ok(Value::Null);
            }
            return body.map_err(|error| Failure {
                status: Some(response.status()),
                message: format!("The server sent an unreadable response: {error}"),
            });
        }
        let body = match body {
            Ok(body) => body,
            Err(_) => Value::Null,
        };
        Err(Failure::http(response.status(), &body))
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Version {
    pub id: String,
    pub version_number: u64,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub change_message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Versions {
    pub versions: Vec<Version>,
    #[serde(default)]
    pub has_more: bool,
}

impl Versions {
    pub(crate) fn latest_id(&self) -> Option<&str> {
        self.versions.first().map(|version| version.id.as_str())
    }

    pub(crate) fn number(&self, id: &str) -> Option<u64> {
        self.versions
            .iter()
            .find(|version| version.id == id)
            .map(|version| version.version_number)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Loaded {
    pub draft: Draft,
    pub versions: Versions,
    pub active: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome<T> {
    Done(T),
    Conflict,
    Refused(String),
}

pub(crate) fn agent_url(id: &str) -> String {
    format!("{AGENTS}/{}", encode(id))
}

fn version_url(agent: &str, version: &str) -> String {
    format!("{}/versions/{}", agent_url(agent), encode(version))
}

fn versions_url(agent: &str, page: usize, per_page: usize) -> String {
    format!(
        "{}/versions?page={page}&perPage={per_page}&orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=DESC",
        agent_url(agent)
    )
}

fn unreadable(error: impl Display) -> Failure {
    Failure {
        status: Some(200),
        message: format!("The server sent an unreadable response: {error}"),
    }
}

fn embedded_versions(details: &Value) -> Option<Versions> {
    let embedded = details.get("versions")?.as_array()?;
    if embedded.is_empty() {
        return None;
    }
    if details.get("hasMore")?.as_bool() != Some(false) {
        return None;
    }
    match Versions::deserialize(details) {
        Ok(versions) => Some(versions),
        Err(_) => None,
    }
}

pub(crate) async fn versions(
    net: &impl Transport,
    agent: &str,
    page: usize,
) -> Result<Versions, Failure> {
    let raw = net
        .send(Call::get(versions_url(agent, page, VERSION_PAGE)))
        .await?;
    Versions::deserialize(raw).map_err(unreadable)
}

async fn latest_version(net: &impl Transport, agent: &str) -> Result<Option<String>, Failure> {
    let raw = net.send(Call::get(versions_url(agent, 0, 1))).await?;
    let Value::Object(mut listed) = raw else {
        return Ok(None);
    };
    let id = match listed.remove("versions") {
        Some(Value::Array(mut versions)) if !versions.is_empty() => match versions.remove(0) {
            Value::Object(mut version) => match version.remove("id") {
                Some(Value::String(id)) => Some(id),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    Ok(id)
}

async fn name_clients(net: &impl Transport, draft: &mut Draft) {
    let details = join_all(draft.mcp_clients.iter().map(|client| async move {
        let id = match client.id.as_deref() {
            Some(id) => id,
            None => "",
        };
        net.send(Call::get(format!("{MCP_CLIENTS}/{}", encode(id))))
            .await
    }))
    .await;
    for (client, details) in draft.mcp_clients.iter_mut().zip(details) {
        let Ok(details) = details else {
            continue;
        };
        match details {
            Value::Object(mut details) => {
                if let Some(Value::String(name)) = details.remove("name") {
                    client.name = name;
                }
                client.description = match details.remove("description") {
                    Some(Value::String(description)) => description,
                    _ => String::new(),
                };
                client.servers = match details.remove("servers") {
                    Some(servers) => servers,
                    None => Value::Null,
                };
            }
            _ => {
                client.description = String::new();
                client.servers = Value::Null;
            }
        }
    }
}

pub(crate) async fn load(net: &impl Transport, agent: &str) -> Result<Loaded, Failure> {
    let details = net
        .send(Call::get(format!("{}?status=draft", agent_url(agent))))
        .await?;
    let mut draft = Draft::from_agent(&details).map_err(|message| Failure {
        status: Some(200),
        message,
    })?;
    let versions = match embedded_versions(&details) {
        Some(versions) => versions,
        None => versions(net, agent, 0).await?,
    };
    name_clients(net, &mut draft).await;
    let active = match details {
        Value::Object(mut details) => match details.remove("activeVersionId") {
            Some(Value::String(id)) => Some(id),
            _ => None,
        },
        _ => None,
    };
    Ok(Loaded {
        draft,
        versions,
        active,
    })
}

pub(crate) async fn load_version(
    net: &impl Transport,
    agent: &str,
    version: &str,
) -> Result<Draft, Failure> {
    let raw = net.send(Call::get(version_url(agent, version))).await?;
    let snapshot = match raw.get("snapshot") {
        Some(snapshot) if snapshot.is_object() => snapshot,
        _ => &raw,
    };
    let mut draft = Draft::from_agent(snapshot).map_err(|message| Failure {
        status: Some(200),
        message,
    })?;
    name_clients(net, &mut draft).await;
    Ok(draft)
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

pub(crate) async fn prompt_problem(net: &impl Transport, draft: &Draft) -> Option<String> {
    let ids = draft.prompt_ids();
    let details = join_all(
        ids.iter()
            .map(|id| net.send(Call::get(format!("{PROMPTS}/{}", encode(id))))),
    )
    .await;
    let unresolved: Vec<&str> = ids
        .iter()
        .zip(&details)
        .filter(|(_, details)| !details.as_ref().is_ok_and(Value::is_object))
        .map(|(id, _)| id.as_str())
        .collect();
    if !unresolved.is_empty() {
        return Some(format!(
            "Unable to verify referenced prompt block{}: {}. Resolve these references or try again before continuing.",
            plural(unresolved.len()),
            unresolved.join(", ")
        ));
    }
    let unpublished: Vec<String> = ids
        .into_iter()
        .zip(&details)
        .filter(|(_, details)| {
            details.as_ref().is_ok_and(|details| {
                details
                    .get("activeVersionId")
                    .and_then(Value::as_str)
                    .is_none()
            })
        })
        .map(|(id, _)| id)
        .collect();
    if unpublished.is_empty() {
        return None;
    }
    let has_text = draft
        .blocks
        .iter()
        .any(|block| matches!(&block.body, BlockBody::Text(text) if !text.trim().is_empty()));
    Some(if has_text || unpublished.len() < details.len() {
        format!(
            "Unable to use unpublished referenced prompt block{}: {}. Publish these prompt blocks and try again.",
            plural(unpublished.len()),
            unpublished.join(", ")
        )
    } else {
        EMPTY_PROMPT.to_owned()
    })
}

async fn store_clients(net: &impl Transport, draft: &mut Draft) -> Result<(), Failure> {
    for client in &mut draft.mcp_clients {
        if client.id.is_none() {
            let created = net
                .send(Call::send(Verb::Post, MCP_CLIENTS, client.create_body()))
                .await?;
            client.id = Some(take_id(created, "the new MCP client has no ID")?);
        }
    }
    Ok(())
}

pub(crate) async fn create(
    net: &impl Transport,
    draft: &mut Draft,
) -> Result<Outcome<String>, Failure> {
    if let Some(problem) = prompt_problem(net, draft).await {
        return Ok(Outcome::Refused(problem));
    }
    store_clients(net, draft).await?;
    let created = net
        .send(Call::send(Verb::Post, AGENTS, draft.create_body()))
        .await?;
    Ok(Outcome::Done(take_id(created, "the new agent has no ID")?))
}

fn take_id(created: Value, problem: &str) -> Result<String, Failure> {
    match created {
        Value::Object(mut fields) => match fields.remove("id") {
            Some(Value::String(id)) => Ok(id),
            _ => Err(unreadable(problem)),
        },
        _ => Err(unreadable(problem)),
    }
}

pub(crate) struct SaveRequest<'a> {
    pub agent: &'a str,
    pub before: &'a Draft,
    pub base: Option<&'a str>,
    pub overwrite: bool,
    pub message: &'a str,
}

pub(crate) async fn save(
    net: &impl Transport,
    draft: &mut Draft,
    request: SaveRequest<'_>,
) -> Result<Outcome<Versions>, Failure> {
    let SaveRequest {
        agent,
        before,
        base,
        overwrite,
        message,
    } = request;
    if let Some(problem) = prompt_problem(net, draft).await {
        return Ok(Outcome::Refused(problem));
    }
    if !overwrite && latest_version(net, agent).await?.as_deref() != base {
        return Ok(Outcome::Conflict);
    }
    store_clients(net, draft).await?;
    let mut body = draft.save_body(before);
    if !message.trim().is_empty()
        && let Value::Object(fields) = &mut body
    {
        fields.insert("changeMessage".into(), json!(message.trim()));
    }
    match net
        .send(Call::send(Verb::Patch, agent_url(agent), body))
        .await
    {
        Err(Failure {
            status: Some(409), ..
        }) if !overwrite => return Ok(Outcome::Conflict),
        sent => sent?,
    };
    for id in std::mem::take(&mut draft.mcp_to_delete) {
        let removed = net
            .send(Call::bare(
                Verb::Delete,
                format!("{MCP_CLIENTS}/{}", encode(&id)),
            ))
            .await;
        if let Err(error) = removed
            && error.status != Some(404)
        {
            draft.mcp_to_delete.push(id);
        }
    }
    versions(net, agent, 0).await.map(Outcome::Done)
}

pub(crate) async fn publish(
    net: &impl Transport,
    agent: &str,
    draft: &Draft,
    base: Option<&str>,
) -> Result<Outcome<String>, Failure> {
    if let Some(problem) = prompt_problem(net, draft).await {
        return Ok(Outcome::Refused(problem));
    }
    let details = net.send(Call::get(agent_url(agent))).await?;
    let latest = latest_version(net, agent).await?;
    match latest {
        Some(latest)
            if details.get("activeVersionId").and_then(Value::as_str) != Some(latest.as_str()) =>
        {
            if Some(latest.as_str()) != base {
                return Ok(Outcome::Conflict);
            }
            activate(net, agent, &latest).await?;
            Ok(Outcome::Done(latest))
        }
        _ => Ok(Outcome::Refused(NOTHING_TO_PUBLISH.into())),
    }
}

pub(crate) async fn activate(
    net: &impl Transport,
    agent: &str,
    version: &str,
) -> Result<(), Failure> {
    net.send(Call::bare(
        Verb::Post,
        format!("{}/activate", version_url(agent, version)),
    ))
    .await
    .map(drop)
}

pub(crate) async fn restore(
    net: &impl Transport,
    agent: &str,
    version: &str,
) -> Result<Loaded, Failure> {
    net.send(Call::bare(
        Verb::Post,
        format!("{}/restore", version_url(agent, version)),
    ))
    .await?;
    load(net, agent).await
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Choice {
    pub id: String,
    pub name: String,
    pub description: String,
}

pub(crate) fn read_choices(raw: &Value, key: &str) -> Vec<Choice> {
    let nested = |entry: &Value, field: &str| {
        entry
            .get("scorer")
            .and_then(|scorer| scorer.get(field))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let configured = |entry: &Value, field: &str| {
        entry
            .get("scorer")
            .and_then(|scorer| scorer.get("config"))
            .and_then(|config| config.get(field))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let choice = |id: &str, entry: &Value| {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| configured(entry, "name"))
            .or_else(|| nested(entry, "name"))
            .filter(|name| !name.is_empty());
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| configured(entry, "description"))
            .or_else(|| nested(entry, "description"));
        Choice {
            id: id.to_owned(),
            name: match name {
                Some(name) => name,
                None => id.to_owned(),
            },
            description: match description {
                Some(description) => description,
                None => String::new(),
            },
        }
    };
    let listed = match raw.get(key) {
        Some(Value::Array(_)) => raw.get(key),
        _ => Some(raw),
    };
    match listed {
        Some(Value::Array(entries)) => entries
            .iter()
            .filter_map(|entry| {
                let id = entry.get("id")?.as_str()?;
                Some(choice(id, entry))
            })
            .collect(),
        Some(Value::Object(entries)) => entries
            .iter()
            .filter(|(_, entry)| entry.is_object())
            .map(|(id, entry)| choice(id, entry))
            .collect(),
        _ => Vec::new(),
    }
}
