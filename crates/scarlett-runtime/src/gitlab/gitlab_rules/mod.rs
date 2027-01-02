mod arrival;
mod event;
mod issue_update;
mod keys;
mod routing;

use crate::integration_core::Failure;
use scarlett_core::contracts::gitlab_subscription_key::normalize_subscription_host;
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Number, Value};
use url::Url;

use crate::gitlab::routed_sources::{Binding, GitLabSelection};
pub use arrival::{embedded_author, merge_request_head, untrusted_arrival};
pub use event::event_name;
pub use issue_update::{IssueCards, IssueUpdate, IssueUpdateOutcome, apply_issue_update};
pub use keys::route_source_keys;
pub use routing::Route;

pub struct ConfiguredKey {
    pub installation_external_id: String,
    pub repository_external_id: String,
}

pub struct RepositoryTarget {
    pub org_id: String,
    pub factory_project_id: String,
}

pub trait RulePorts: Sync {
    fn configured_external_keys(
        &self,
    ) -> impl Future<Output = Result<Vec<ConfiguredKey>, Failure>> + Send;

    fn repository_targets(
        &self,
        installation_external_id: &str,
        repository_external_id: &str,
    ) -> impl Future<Output = Result<Vec<RepositoryTarget>, Failure>> + Send;

    fn installation_host(
        &self,
        org_id: &str,
        installation_external_id: &str,
    ) -> impl Future<Output = Result<Option<String>, Failure>> + Send;

    fn factory_project_exists(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> impl Future<Output = Result<bool, Failure>> + Send;

    fn gitlab_selection(
        &self,
        org_id: &str,
    ) -> impl Future<Output = Result<GitLabSelection, Failure>> + Send;

    fn gitlab_bindings(
        &self,
        org_id: &str,
    ) -> impl Future<Output = Result<Vec<Binding>, Failure>> + Send;

    fn resolve_active_connection(
        &self,
        connection_id: &str,
        host: &str,
    ) -> impl Future<Output = Result<Option<String>, Failure>> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ignored,
    Missing,
}

#[derive(Debug, PartialEq)]
pub enum Ingest {
    Done(Status),
    Routed(Routed),
}

#[derive(Debug, PartialEq)]
pub struct Routed {
    pub event: &'static str,
    pub routes: Vec<Route>,
}

pub async fn ingest<P: RulePorts>(
    ports: &P,
    parsed: &ParsedGitLabWebhook,
) -> Result<Ingest, Failure> {
    let Some(event) = event_name(parsed) else {
        return Ok(Ingest::Done(Status::Ignored));
    };
    let project = parsed.payload.get("project").and_then(Value::as_object);
    let project_id = project.and_then(|project| project.get("id"));
    let project_path = project.and_then(|project| project.get("path_with_namespace"));
    let host = host_from_payload(parsed);
    let username = non_empty_str(parsed.payload.get("user_username")).or_else(|| {
        parsed
            .payload
            .get("user")
            .and_then(Value::as_object)
            .and_then(|user| non_empty_str(user.get("username")))
    });
    let (Some(project_id), Some(_), Some(host), Some(_)) = (
        project_id
            .and_then(Value::as_number)
            .filter(|number| number.as_f64() != Some(0.0)),
        non_empty_str(project_path),
        host,
        username,
    ) else {
        return Ok(Ingest::Done(Status::Ignored));
    };
    let project_number: &Number = project_id;
    let repository_id = project_number.to_string();

    let found = routing::targets(ports, &repository_id, &host).await?;
    if found.is_empty() {
        return Ok(Ingest::Done(Status::Ignored));
    }

    let mut decisions = Vec::with_capacity(found.len());
    for candidate in found {
        decisions
            .push(routing::decide_target(ports, parsed, &candidate, &host, project_number).await?);
    }

    let routes: Vec<Route> = decisions
        .iter()
        .filter_map(|decision| match decision {
            routing::Decision::Eligible(route) => Some(route.clone()),
            _ => None,
        })
        .collect();
    if !routes.is_empty() {
        return Ok(Ingest::Routed(Routed { event, routes }));
    }
    Ok(Ingest::Done(match decisions.first() {
        Some(routing::Decision::Missing) => Status::Missing,
        _ => Status::Ignored,
    }))
}

pub(crate) fn normalize_host(host: &str) -> String {
    normalize_subscription_host(host)
}

pub(crate) fn host_from_payload(parsed: &ParsedGitLabWebhook) -> Option<String> {
    let declared = parsed
        .instance_host
        .as_deref()
        .filter(|host| !host.is_empty())
        .map(normalize_host)
        .filter(|host| !host.is_empty());
    let Some(project_url) = parsed
        .payload
        .get("project")
        .and_then(Value::as_object)
        .and_then(|project| non_empty_str(project.get("web_url")))
    else {
        return declared;
    };
    let url = match Url::parse(project_url) {
        Ok(url) => url,
        Err(_) => return None,
    };
    let payload_host = url_host(&url)?;
    let payload_host = normalize_host(&payload_host);
    match declared {
        Some(declared) if declared != payload_host => None,
        _ => Some(payload_host),
    }
}

fn url_host(url: &Url) -> Option<String> {
    let name = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{name}:{port}"),
        None => name.to_owned(),
    })
}

pub(crate) fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests;
