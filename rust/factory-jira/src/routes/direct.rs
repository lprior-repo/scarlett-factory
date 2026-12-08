//! `integrations/jira/routes.js`: the direct (deployment-credential) Jira
//! routes. `status` is always registered; the other two only when the
//! feature is enabled.

use serde_json::{Value, json};

use super::{
    IntakeService, IssueQuery, IssueRecord, ReadError, Reply, RouteAuth, RouteResult, SourceRecord,
    WorkItemLookup, identifier_matches, intake_disabled, issue_body, issue_not_found,
    jira_fetch_error, metadata_string, project_scope, resolve_org_tenant, validate_issue_query,
};
use crate::binding_scope::SourceScope;
use crate::integration::deployment_connection;

const AUTH_MESSAGE: &str =
    "Jira rejected the configured credentials. Check JIRA_EMAIL and JIRA_API_TOKEN.";

/// The Jira collaborator the direct routes read.
pub trait DirectJira {
    fn base_url(&self) -> &str;
    fn list_sources(&self, org_id: &str) -> Result<Vec<SourceRecord>, ReadError>;
    fn get_issue(
        &self,
        connection: &Value,
        issue_id: &str,
    ) -> Result<Option<IssueRecord>, ReadError>;
}

/// The direct route set. Build it from the optional collaborators the host
/// has configured; a missing collaborator disables the feature.
pub struct DirectRoutes<'a, A, J, I, W> {
    pub auth: &'a A,
    pub jira: Option<&'a J>,
    pub intake: Option<&'a I>,
    pub work_items: Option<&'a W>,
}

/// The routes registered when the feature is enabled.
pub struct ActiveDirect<'a, A, J, I, W> {
    auth: &'a A,
    jira: &'a J,
    intake: &'a I,
    work_items: Option<&'a W>,
}

impl<'a, A: RouteAuth, J: DirectJira, I: IntakeService, W: WorkItemLookup>
    DirectRoutes<'a, A, J, I, W>
{
    /// The enabled route set, or `None` when only `status` is registered.
    pub fn active(&self) -> Option<ActiveDirect<'a, A, J, I, W>> {
        let (jira, intake) = self.jira.zip(self.intake)?;
        self.auth.enabled().then_some(ActiveDirect {
            auth: self.auth,
            jira,
            intake,
            work_items: self.work_items,
        })
    }

    /// The paths this route set registers.
    pub fn paths(&self) -> Vec<&'static str> {
        let mut paths = vec!["GET /web/jira/status"];
        if self.active().is_some() {
            paths.extend(["GET /web/jira/projects", "GET /web/jira/issues/:identifier"]);
        }
        paths
    }

    /// `GET /web/jira/status`.
    pub fn status(&self) -> RouteResult {
        let jira_configured = self.jira.is_some();
        let diagnostics = || diagnostics(jira_configured, self.auth.enabled());
        let Some(jira) = self.active().map(|active| active.jira) else {
            return Ok(Reply {
                status: 200,
                body: json!({
                    "enabled": false,
                    "configured": jira_configured,
                    "mode": "direct",
                    "site": null,
                    "reason": "missing_config",
                    "diagnostics": diagnostics(),
                }),
            });
        };
        self.auth.ensure_user()?;
        let Some(tenant) = self.auth.tenant() else {
            return Ok(Reply {
                status: 401,
                body: json!({ "error": "unauthorized", "reason": "auth_required" }),
            });
        };
        let site = site_host(jira.base_url()).map_err(|_| "Invalid URL".to_owned())?;
        if tenant.org_id.as_deref().is_none_or(str::is_empty) {
            return Ok(Reply {
                status: 200,
                body: json!({
                    "enabled": true,
                    "configured": true,
                    "mode": "direct",
                    "organizationRequired": true,
                    "site": site,
                    "reason": "organization_required",
                    "diagnostics": diagnostics(),
                }),
            });
        }
        Ok(Reply {
            status: 200,
            body: json!({
                "enabled": true,
                "configured": true,
                "mode": "direct",
                "site": site,
                "reason": "ready",
                "diagnostics": diagnostics(),
            }),
        })
    }
}

impl<A: RouteAuth, J: DirectJira, I: IntakeService, W: WorkItemLookup>
    ActiveDirect<'_, A, J, I, W>
{
    /// `GET /web/jira/projects`.
    pub fn projects(&self) -> RouteResult {
        let org_id = match resolve_org_tenant(self.auth) {
            Ok(org_id) => org_id,
            Err(early) => return early,
        };
        match self.jira.list_sources(&org_id) {
            Ok(sources) => Ok(Reply {
                status: 200,
                body: json!({ "projects": sources.iter().map(project).collect::<Vec<_>>() }),
            }),
            Err(err) => Ok(jira_fetch_error(err, AUTH_MESSAGE)),
        }
    }

    /// `GET /web/jira/issues/:identifier`.
    pub fn issue(&self, query: &IssueQuery<'_>) -> RouteResult {
        let org_id = match resolve_org_tenant(self.auth) {
            Ok(org_id) => org_id,
            Err(early) => return early,
        };
        let valid = match validate_issue_query(query) {
            Ok(valid) => valid,
            Err(reply) => return Ok(reply),
        };
        self.intake.ensure_ready()?;
        let selection = self.intake.get_config(&org_id)?;
        if !selection.enabled {
            return Ok(intake_disabled());
        }
        let scope = project_scope(
            self.intake,
            &org_id,
            valid.factory_project_id,
            &selection.source_ids,
        )?;
        if scope.scopes.is_empty() {
            return Ok(issue_not_found());
        }
        match self.find(
            &scope,
            &org_id,
            valid.factory_project_id,
            valid.issue_ref,
            valid.identifier,
        ) {
            Ok(Some(issue)) => Ok(Reply {
                status: 200,
                body: issue_body(&issue),
            }),
            Ok(None) => Ok(issue_not_found()),
            Err(err) => Ok(jira_fetch_error(err, AUTH_MESSAGE)),
        }
    }

    /// Fetches the issue and keeps it only when this Factory project routes
    /// it: its source is in scope and either a label slice takes it or a work
    /// item already exists for it.
    fn find(
        &self,
        scope: &SourceScope<'_, I>,
        org_id: &str,
        factory_project_id: &str,
        issue_ref: &str,
        identifier: &str,
    ) -> Result<Option<IssueRecord>, ReadError> {
        let Some(issue) = self.jira.get_issue(&deployment_connection(), issue_ref)? else {
            return Ok(None);
        };
        let Some(source_id) = issue
            .source_id
            .as_deref()
            .filter(|source| scope.source_ids.iter().any(|id| id == source))
        else {
            return Ok(None);
        };
        let routed = scope.takes(source_id, &issue.labels)
            || match self.work_items {
                Some(work_items) => {
                    work_items.has_project_source(org_id, factory_project_id, &issue.id)?
                }
                None => false,
            };
        Ok((routed && identifier_matches(&issue, identifier)).then_some(issue))
    }
}

fn project(source: &SourceRecord) -> Value {
    json!({
        "id": source.id,
        "name": source.name,
        "key": metadata_string(&source.metadata, "key"),
    })
}

/// `diagnostics()` for the direct routes: the app database is always
/// configured here.
fn diagnostics(jira_configured: bool, auth_enabled: bool) -> Value {
    json!({
        "jiraConfigured": jira_configured,
        "factoryAuthEnabled": auth_enabled,
        "appDbConfigured": true,
    })
}

/// `new URL(baseUrl).host`: the hostname, with the port when it is not the
/// scheme default.
fn site_host(base_url: &str) -> Result<String, url::ParseError> {
    let url = url::Url::parse(base_url)?;
    let host = url.host_str().unwrap_or_default();
    Ok(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}
