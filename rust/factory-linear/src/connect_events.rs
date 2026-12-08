//! Linear Platform Connect event ingress, ported from the installed Factory handler.
//!
//! The handler keeps unverified deliveries out of all ports, scopes each event to
//! its connection's workspace and owning Factory organization, and retries any
//! delivery whose project application fails. External calls stay behind
//! [`ConnectEventPorts`] so replay tests never mount a live API.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use url::Url;

/// Maximum number of delivery keys retained for duplicate suppression.
pub const RECENT_KEYS_LIMIT: usize = 1_000;

const CONNECT_EVENT_USER_ID: &str = "linear-connect-events";

/// One Platform Connect delivery projected to the fields the handler reads.
#[derive(Debug, Clone, Copy)]
pub struct ConnectEventDelivery<'a> {
    pub id: &'a str,
    pub connection_id: &'a str,
    pub dedupe_key: &'a str,
    pub unverified: bool,
    pub payload_parse_error: bool,
    pub payload: Option<&'a Value>,
}

/// The retained delivery keys in insertion order plus an O(1) membership index.
#[derive(Debug)]
pub struct RecentKeys {
    ordered: VecDeque<Arc<String>>,
    keys: HashSet<Arc<String>>,
}

impl RecentKeys {
    /// Allocates storage for exactly the handler's bounded replay window.
    pub fn new() -> Self {
        Self {
            ordered: VecDeque::with_capacity(RECENT_KEYS_LIMIT),
            keys: HashSet::with_capacity(RECENT_KEYS_LIMIT),
        }
    }

    /// Number of deliveries currently remembered.
    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    /// Whether the replay window has any retained deliveries.
    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    fn contains(&self, key: &String) -> bool {
        self.keys.contains(key)
    }

    fn remember(&mut self, key: String) {
        if self.ordered.len() == RECENT_KEYS_LIMIT
            && let Some(oldest) = self.ordered.pop_front()
        {
            self.keys.remove(&oldest);
        }
        let key = Arc::new(key);
        self.keys.insert(Arc::clone(&key));
        self.ordered.push_back(key);
    }
}

impl Default for RecentKeys {
    fn default() -> Self {
        Self::new()
    }
}

/// Connection identity used to enforce workspace and organization isolation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionWorkspace {
    pub linear_workspace_id: String,
    pub resource_id: Option<String>,
}

/// A Factory project returned by the host's `projects.listAll` port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryProject {
    pub id: String,
    pub org_id: String,
}

/// External-source fields used when testing whether a shared card belongs to issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedExternalSource {
    pub integration_id: Option<String>,
    pub source_type: Option<String>,
    pub external_id: Option<String>,
    pub url: Option<String>,
}

/// The relevant immutable issue ID and external source of a shared card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedWorkItem {
    pub external_source: Option<SharedExternalSource>,
    pub linear_issue_id: Option<String>,
}

/// The issue metadata shape passed to Linear rules ingestion by the JS handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectEventIssue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub url: String,
    pub state: String,
    pub state_type: String,
    pub priority_label: String,
    pub assignee: Option<String>,
    pub creator: Option<String>,
    pub team: Option<String>,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ConnectEventIssue {
    /// The exact issue object supplied in the original `ingest({ issues: [issue] })`.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "identifier": self.identifier,
            "title": self.title,
            "url": self.url,
            "state": self.state,
            "stateType": self.state_type,
            "priorityLabel": self.priority_label,
            "assignee": self.assignee,
            "creator": self.creator,
            "team": self.team,
            "labels": self.labels,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

/// The outcome returned by one delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectEventOutcome {
    Unverified,
    Duplicate,
    Ignored,
    UnknownConnection,
    WorkspaceMismatch,
    Dispatched,
}

impl ConnectEventOutcome {
    /// The original handler's string outcome.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Duplicate => "duplicate",
            Self::Ignored => "ignored",
            Self::UnknownConnection => "unknown_connection",
            Self::WorkspaceMismatch => "workspace_mismatch",
            Self::Dispatched => "dispatched",
        }
    }
}

/// A direct boundary failure or the aggregate the poller receives after project failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectEventError<E> {
    Dependency(E),
    ProjectFailures {
        identifier: String,
        failures: Vec<String>,
    },
}

impl<E: fmt::Display> fmt::Display for ConnectEventError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dependency(error) => fmt::Display::fmt(error, f),
            Self::ProjectFailures {
                identifier,
                failures,
            } => write!(
                f,
                "Linear issue {identifier} could not be applied to {}",
                failures.join("; ")
            ),
        }
    }
}

/// Host operations used by the event handler. Implementations are the only I/O boundary.
pub trait ConnectEventPorts: Send {
    type Error: fmt::Display + Send;

    fn connection_workspace(
        &mut self,
        connection_id: &str,
    ) -> impl Future<Output = Result<Option<ConnectionWorkspace>, Self::Error>> + Send;

    fn list_projects(
        &mut self,
    ) -> impl Future<Output = Result<Vec<FactoryProject>, Self::Error>> + Send;

    fn copy_legacy_cards(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
        source_key: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    fn list_shared(
        &mut self,
        org_id: &str,
        factory_project_id: &str,
    ) -> impl Future<Output = Result<Vec<SharedWorkItem>, Self::Error>> + Send;

    fn ingest(
        &mut self,
        org_id: &str,
        user_id: &str,
        factory_project_id: &str,
        issue: &ConnectEventIssue,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    fn warn(&mut self, message: &str, fields: Value);

    fn on_unverified_dropped(&mut self) {}
}

/// Handles one Linear webhook from the Platform Connect event log.
///
/// Only `ignored` and successfully `dispatched` events are remembered. Workspace,
/// project-list, and per-project failures remain retryable by the event poller.
pub async fn handle_linear_connect_event<P: ConnectEventPorts>(
    event: ConnectEventDelivery<'_>,
    ports: &mut P,
    recent_keys: &mut RecentKeys,
) -> Result<ConnectEventOutcome, ConnectEventError<P::Error>> {
    if event.unverified {
        ports.on_unverified_dropped();
        ports.warn(
            "Platform Linear dropped an unverified event.",
            json!({ "connectionId": event.connection_id, "eventId": event.id }),
        );
        return Ok(ConnectEventOutcome::Unverified);
    }

    let key = format!("linear:{}:{}", event.connection_id, event.dedupe_key);
    if recent_keys.contains(&key) {
        return Ok(ConnectEventOutcome::Duplicate);
    }

    let Some(body) = webhook_body(&event) else {
        recent_keys.remember(key);
        return Ok(ConnectEventOutcome::Ignored);
    };
    if body.event_type != "Issue" {
        recent_keys.remember(key);
        return Ok(ConnectEventOutcome::Ignored);
    }

    let workspace = ports
        .connection_workspace(event.connection_id)
        .await
        .map_err(ConnectEventError::Dependency)?;
    let Some(workspace) = workspace else {
        ports.warn(
            "Platform Linear event names a connection the project does not list as active; skipped.",
            json!({ "connectionId": event.connection_id, "eventId": event.id }),
        );
        return Ok(ConnectEventOutcome::UnknownConnection);
    };
    if body
        .organization_id
        .is_some_and(|organization_id| organization_id != workspace.linear_workspace_id)
    {
        ports.warn(
            "Platform Linear event names another workspace than its connection; rejected.",
            json!({
                "connectionId": event.connection_id,
                "eventId": event.id,
                "connectionWorkspaceId": workspace.linear_workspace_id,
                "payloadWorkspaceId": body.organization_id,
            }),
        );
        return Ok(ConnectEventOutcome::WorkspaceMismatch);
    }

    let Some(issue) = parse_issue(&body) else {
        ports.warn(
            "Platform Linear Issue event has no usable issue payload; skipped.",
            json!({ "connectionId": event.connection_id, "eventId": event.id }),
        );
        recent_keys.remember(key);
        return Ok(ConnectEventOutcome::Ignored);
    };

    let projects = ports
        .list_projects()
        .await
        .map_err(ConnectEventError::Dependency)?;
    let owner = connection_owner(workspace.resource_id.as_deref(), &projects);
    if matches!(owner, ConnectionOwner::UnknownProject) {
        ports.warn(
            "Platform Linear event names a connection scoped to a Factory project this deployment lacks; skipped.",
            json!({
                "connectionId": event.connection_id,
                "eventId": event.id,
                "resourceId": workspace.resource_id,
            }),
        );
        return Ok(ConnectEventOutcome::UnknownConnection);
    }

    let issue_workspace_key = workspace_url_key(&issue.url);
    let source_key = format!("linear:{}", issue.identifier);
    let mut failures = Vec::new();
    for project in projects.iter().filter(|project| owner.includes(project)) {
        let owned_by_connection = owner.owns(project);
        if let Err(error) = apply_to_project(
            ports,
            project,
            &source_key,
            &issue,
            owned_by_connection,
            issue_workspace_key.as_deref(),
        )
        .await
        {
            failures.push(format!("{}: {error}", project.id));
        }
    }

    if !failures.is_empty() {
        return Err(ConnectEventError::ProjectFailures {
            identifier: issue.identifier,
            failures,
        });
    }
    recent_keys.remember(key);
    Ok(ConnectEventOutcome::Dispatched)
}

#[derive(Clone, Copy)]
enum ConnectionOwner<'a> {
    Organization(&'a str),
    Ambiguous,
    UnknownProject,
}

impl ConnectionOwner<'_> {
    fn includes(self, project: &FactoryProject) -> bool {
        match self {
            Self::Organization(org_id) => project.org_id == org_id,
            Self::Ambiguous => true,
            Self::UnknownProject => false,
        }
    }

    fn owns(self, project: &FactoryProject) -> bool {
        matches!(self, Self::Organization(org_id) if project.org_id == org_id)
    }
}

fn connection_owner<'a>(
    resource_id: Option<&str>,
    projects: &'a [FactoryProject],
) -> ConnectionOwner<'a> {
    if let Some(resource_id) = resource_id.filter(|id| !id.is_empty()) {
        return projects
            .iter()
            .find(|project| project.id == resource_id)
            .map_or(ConnectionOwner::UnknownProject, |project| {
                ConnectionOwner::Organization(&project.org_id)
            });
    }
    let Some(first) = projects.first() else {
        return ConnectionOwner::Ambiguous;
    };
    if projects
        .iter()
        .all(|project| project.org_id == first.org_id)
    {
        ConnectionOwner::Organization(&first.org_id)
    } else {
        ConnectionOwner::Ambiguous
    }
}

struct WebhookBody<'a> {
    event_type: &'a str,
    organization_id: Option<&'a str>,
    url: Option<&'a str>,
    created_at: Option<&'a str>,
    data: Option<&'a Map<String, Value>>,
}

fn webhook_body<'a>(event: &ConnectEventDelivery<'a>) -> Option<WebhookBody<'a>> {
    if event.payload_parse_error {
        return None;
    }
    let raw = event.payload?.as_object()?;
    Some(WebhookBody {
        event_type: string_field(raw, "type")?,
        organization_id: string_field(raw, "organizationId"),
        url: string_field(raw, "url"),
        created_at: string_field(raw, "createdAt"),
        data: raw.get("data").and_then(Value::as_object),
    })
}

fn parse_issue(body: &WebhookBody<'_>) -> Option<ConnectEventIssue> {
    let raw = body.data?;
    let id = nonempty_string(raw, "id")?;
    let identifier = nonempty_string(raw, "identifier")?;
    let title = nonempty_string(raw, "title")?;
    let url = string_field(raw, "url").or(body.url)?;
    if url.is_empty() {
        return None;
    }
    let state = nested_object(raw, "state");
    let assignee = nested_string(raw, "assignee", "name");
    let creator = nested_object(raw, "user")
        .or_else(|| nested_object(raw, "creator"))
        .and_then(|user| string_field(user, "name"))
        .map(str::to_owned);
    let created_at = string_field(raw, "createdAt")
        .or(body.created_at)
        .map_or_else(String::new, str::to_owned);
    let updated_at =
        string_field(raw, "updatedAt").map_or_else(|| created_at.clone(), str::to_owned);
    Some(ConnectEventIssue {
        id: id.to_owned(),
        identifier: identifier.to_owned(),
        title: title.to_owned(),
        url: url.to_owned(),
        state: state
            .and_then(|value| string_field(value, "name"))
            .map_or_else(String::new, str::to_owned),
        state_type: state
            .and_then(|value| string_field(value, "type"))
            .map_or_else(String::new, str::to_owned),
        priority_label: string_field(raw, "priorityLabel").map_or_else(String::new, str::to_owned),
        assignee,
        creator,
        team: nested_string(raw, "team", "name"),
        labels: raw
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|label| label.as_object())
            .filter_map(|label| string_field(label, "name"))
            .map(str::to_owned)
            .collect(),
        created_at,
        updated_at,
    })
}

fn string_field<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

fn nonempty_string<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    string_field(object, key).filter(|value| !value.is_empty())
}

fn nested_object<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    object.get(key).and_then(Value::as_object)
}

fn nested_string(object: &Map<String, Value>, parent: &str, child: &str) -> Option<String> {
    nested_object(object, parent)
        .and_then(|nested| string_field(nested, child))
        .map(str::to_owned)
}

async fn apply_to_project<P: ConnectEventPorts>(
    ports: &mut P,
    project: &FactoryProject,
    source_key: &str,
    issue: &ConnectEventIssue,
    owned_by_connection: bool,
    issue_workspace_key: Option<&str>,
) -> Result<(), P::Error> {
    ports
        .copy_legacy_cards(&project.org_id, &project.id, source_key)
        .await?;
    let items = ports.list_shared(&project.org_id, &project.id).await?;
    if !items.iter().any(|item| {
        matches_issue(
            item,
            source_key,
            issue.id.as_str(),
            owned_by_connection,
            issue_workspace_key,
        )
    }) {
        return Ok(());
    }
    ports
        .ingest(&project.org_id, CONNECT_EVENT_USER_ID, &project.id, issue)
        .await
}

fn matches_issue(
    item: &SharedWorkItem,
    source_key: &str,
    issue_id: &str,
    owned_by_connection: bool,
    issue_workspace_key: Option<&str>,
) -> bool {
    let Some(source) = item.external_source.as_ref() else {
        return false;
    };
    if source.integration_id.as_deref() != Some("linear")
        || source.source_type.as_deref() != Some("issue")
    {
        return false;
    }
    if let Some(known_issue_id) = item.linear_issue_id.as_deref().filter(|id| !id.is_empty()) {
        return known_issue_id == issue_id;
    }
    let Some(workspace_key) = issue_workspace_key else {
        return false;
    };
    owned_by_connection
        && source.external_id.as_deref() == Some(source_key)
        && source
            .url
            .as_deref()
            .and_then(workspace_url_key)
            .is_some_and(|candidate| candidate == workspace_key)
}

fn workspace_url_key(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    if parsed.host_str()? != "linear.app" {
        return None;
    }
    let mut segments = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty());
    let workspace = segments.next()?;
    if segments.next()? != "issue" {
        return None;
    }
    Some(workspace.to_owned())
}
