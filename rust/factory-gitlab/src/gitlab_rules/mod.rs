//! Port of `GitLabRules.ingest` and its target resolution (`integrations/gitlab/rules.js`).
//!
//! Pinned source: `dist/integrations/gitlab/rules.js` lines 126–387 (event naming, host and
//! target resolution, eligibility and connection resolution). Boards loading, card effects,
//! trust, receipts and the not-routed re-ingest are NOT ported here yet; [`ingest`] reports
//! eligible targets as [`Ingest::Routed`] data and never claims they were applied.

mod event;
mod issue_update;
mod keys;
mod target;

use factory_integration_core::Failure;
use mastra_contracts::gitlab_subscription_key::normalize_subscription_host;
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Number, Value};
use url::Url;

use crate::routed_sources::{Binding, GitLabSelection};
pub use event::event_name;
pub use target::Route;
pub use issue_update::{apply_issue_update, IssueCards, IssueUpdate, IssueUpdateOutcome};

/// A repository installation key from the source-control store.
pub struct ConfiguredKey {
    pub installation_external_id: String,
    pub repository_external_id: String,
}

/// A factory project linked to a repository through an installation.
pub struct RepositoryTarget {
    pub org_id: String,
    pub factory_project_id: String,
}

/// The reads the rules need. Implemented by the app adapter over the real stores.
pub trait RulePorts: Sync {
    fn configured_external_keys(
        &self,
    ) -> impl Future<Output = Result<Vec<ConfiguredKey>, Failure>> + Send;

    fn repository_targets(
        &self,
        installation_external_id: &str,
        repository_external_id: &str,
    ) -> impl Future<Output = Result<Vec<RepositoryTarget>, Failure>> + Send;

    /// The GitLab host recorded on the installation, `None` when absent or empty.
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

    /// The active connection for `connection_id` on `host`, `None` to keep `connection_id`.
    fn resolve_active_connection(
        &self,
        connection_id: &str,
        host: &str,
    ) -> impl Future<Output = Result<Option<String>, Failure>> + Send;
}

/// The settled status a delivery reports when no target was eligible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ignored,
    Missing,
}

/// The outcome of resolving a delivery against its targets.
#[derive(Debug, PartialEq)]
pub enum Ingest {
    /// No eligible target; `settled` is false, as in the JavaScript `combined` result.
    Done(Status),
    /// At least one eligible target. Effects are not applied by this module yet.
    Routed(Routed),
}

/// Eligible routes for one delivery, with the event they were resolved for.
#[derive(Debug, PartialEq)]
pub struct Routed {
    pub event: &'static str,
    pub routes: Vec<Route>,
}

/// Port of `GitLabRules.ingest`: resolves the delivery to eligible targets. Errors from any port
/// propagate before anything is dispatched.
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

    let found = target::targets(ports, &repository_id, &host).await?;
    if found.is_empty() {
        return Ok(Ingest::Done(Status::Ignored));
    }

    let mut decisions = Vec::with_capacity(found.len());
    for candidate in found {
        decisions
            .push(target::decide_target(ports, parsed, &candidate, &host, project_number).await?);
    }

    let routes: Vec<Route> = decisions
        .iter()
        .filter_map(|decision| match decision {
            target::Decision::Eligible(route) => Some(route.clone()),
            _ => None,
        })
        .collect();
    if !routes.is_empty() {
        return Ok(Ingest::Routed(Routed { event, routes }));
    }
    // JavaScript `combined`: with no committed or replayed result, the first target's status.
    Ok(Ingest::Done(match decisions.first() {
        Some(target::Decision::Missing) => Status::Missing,
        _ => Status::Ignored,
    }))
}

/// Port of `normalizeHost`: trims, lowercases and drops one trailing dot.
pub(crate) fn normalize_host(host: &str) -> String {
    normalize_subscription_host(host)
}

/// Port of `hostFromPayload`. The project web URL is authoritative; a declared instance host
/// that disagrees with it yields `None`. An invalid project URL yields `None`.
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
    let url = Url::parse(project_url).ok()?;
    let payload_host = url_host(&url)?;
    let payload_host = normalize_host(&payload_host);
    match declared {
        Some(declared) if declared != payload_host => None,
        _ => Some(payload_host),
    }
}

/// `URL.host`: the hostname, with the port when it is not the scheme default.
fn url_host(url: &Url) -> Option<String> {
    let name = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{name}:{port}"),
        None => name.to_owned(),
    })
}

/// A non-empty JSON string, like the JavaScript `string` helper.
pub(crate) fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests;
