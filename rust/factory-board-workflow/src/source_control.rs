//! Source-control storage as the start coordinator reads it (JS `sourceControl`
//! handle), plus the environment-repository resolution built on it.

use serde_json::Value;

/// Failure from a source-control read. `ConnectionNotFound` mirrors
/// `SourceControlConnectionNotFoundError`, which list walks skip past.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceControlError {
    ConnectionNotFound,
    Failed(String),
}

/// The source-control handle the start coordinator reads from.
pub trait SourceControl {
    /// The integration this handle belongs to (`sourceControl.integrationId`).
    fn integration_id(&self) -> &str;

    /// `sessions.getBySessionId`.
    fn session_by_id(&self, session_id: &str) -> Result<Option<Value>, SourceControlError>;

    /// `connections.get`.
    fn connection(&self, org_id: &str, id: &str) -> Result<Option<Value>, SourceControlError>;

    /// `connections.list` for a factory project.
    fn connections(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<Value>, SourceControlError>;

    /// `projectRepositories.get`.
    fn project_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<Value>, SourceControlError>;

    /// `projectRepositories.list` for a connection.
    fn project_repositories(
        &self,
        org_id: &str,
        connection_id: &str,
    ) -> Result<Vec<Value>, SourceControlError>;

    /// `projectRepositories.listByProject`.
    fn project_repositories_by_project(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<Value>, SourceControlError>;

    /// `repositories.get`.
    fn repository(&self, org_id: &str, id: &str) -> Result<Option<Value>, SourceControlError>;
}

/// A repository link resolved to its repository and connection rows.
#[derive(Debug, Clone)]
pub struct EnvironmentRepository {
    pub link: Value,
    pub repository: Value,
    pub connection: Value,
}

/// The `inEnvironment` links of a factory in position order, resolved to their
/// repository and connection rows. Links whose rows are missing are skipped.
pub fn resolve_environment_repositories(
    sc: &dyn SourceControl,
    org_id: &str,
    factory_project_id: &str,
) -> Result<Vec<EnvironmentRepository>, SourceControlError> {
    let integration = sc.integration_id();
    let connections = sc.connections(org_id, factory_project_id)?;
    let mut links = sc.project_repositories_by_project(org_id, factory_project_id)?;
    links.retain(|link| link.get("inEnvironment").and_then(Value::as_bool) == Some(true));
    links.sort_by(|a, b| {
        position(a)
            .cmp(&position(b))
            .then_with(|| created_at(a).cmp(created_at(b)))
    });
    let mut resolved = Vec::new();
    for link in links {
        if let Some(entry) = resolve_link(sc, org_id, integration, &connections, link)? {
            resolved.push(entry);
        }
    }
    Ok(resolved)
}

fn resolve_link(
    sc: &dyn SourceControl,
    org_id: &str,
    integration: &str,
    connections: &[Value],
    link: Value,
) -> Result<Option<EnvironmentRepository>, SourceControlError> {
    let connection_id = str_field(&link, "connectionId");
    let connection = connections.iter().find(|c| {
        str_field(c, "id") == connection_id && str_field(c, "integrationId") == integration
    });
    let Some(connection) = connection else {
        return Ok(None);
    };
    let Some(repository) = sc.repository(org_id, str_field(&link, "repositoryId"))? else {
        return Ok(None);
    };
    Ok(Some(EnvironmentRepository {
        link,
        repository,
        connection: connection.clone(),
    }))
}

fn str_field<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn position(link: &Value) -> i64 {
    link.get("position").and_then(Value::as_i64).unwrap_or(0)
}

fn created_at(link: &Value) -> &str {
    str_field(link, "createdAt")
}
