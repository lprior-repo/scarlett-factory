//! `integrations/platform/jira/routes.js`: the Mastra Platform Jira routes.
//! Connections come from the platform, and issues are resolved through the
//! intake dispatch rather than the deployment credential.

use serde_json::{Value, json};

use super::{
    IntakeDispatch, IntakeService, IssueQuery, IssueRecord, ReadError, Reply, RouteAuth,
    RouteResult, SourceRecord, WorkItemLookup, identifier_matches, intake_disabled, issue_body,
    issue_not_found, jira_fetch_error, metadata_string, project_scope, resolve_org_tenant,
    validate_issue_query,
};
use crate::binding_scope::SourceScope;
use crate::intake::Dispatch;

const AUTH_MESSAGE: &str = "Jira rejected the connected account. Reconnect it in Mastra Platform.";

/// The Jira collaborator the platform routes read.
pub trait PlatformJira {
    fn list_sources(&self, org_id: &str) -> Result<Vec<SourceRecord>, ReadError>;
    /// The platform's connections, passed through as the SPA receives them.
    fn list_connections(&self) -> Result<Vec<Value>, ReadError>;
    fn get_issue(&self, dispatch: &Dispatch) -> Result<Option<IssueRecord>, ReadError>;
    /// `jira.intake.resolveIntakeDispatch`; `None` when the host omits it.
    fn dispatch(&self) -> Option<&dyn IntakeDispatch>;
}

/// The platform route set. The Jira and intake collaborators are optional:
/// a missing one disables the feature.
pub struct PlatformRoutes<'a, A, J, I, W> {
    pub auth: &'a A,
    pub jira: Option<&'a J>,
    pub intake: Option<&'a I>,
    pub work_items: Option<&'a W>,
    pub app_db_configured: bool,
}

/// The routes registered when the feature is enabled.
pub struct ActivePlatform<'a, A, J, I, W> {
    auth: &'a A,
    jira: &'a J,
    intake: &'a I,
    work_items: Option<&'a W>,
}

impl<'a, A: RouteAuth, J: PlatformJira, I: IntakeService, W: WorkItemLookup>
    PlatformRoutes<'a, A, J, I, W>
{
    /// The enabled route set, or `None` when only `status` is registered.
    pub fn active(&self) -> Option<ActivePlatform<'a, A, J, I, W>> {
        let (jira, intake) = self.jira.zip(self.intake)?;
        self.auth.enabled().then_some(ActivePlatform {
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

    fn diagnostics(&self) -> Value {
        json!({
            "jiraConfigured": self.jira.is_some(),
            "factoryAuthEnabled": self.auth.enabled(),
            "appDbConfigured": self.app_db_configured,
        })
    }

    /// `GET /web/jira/status`.
    pub fn status(&self) -> RouteResult {
        let Some(active) = self.active() else {
            return Ok(Reply {
                status: 200,
                body: json!({
                    "enabled": false,
                    "configured": self.jira.is_some(),
                    "mode": "platform",
                    "site": null,
                    "reason": "missing_config",
                    "diagnostics": self.diagnostics(),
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
        if tenant.org_id.as_deref().is_none_or(str::is_empty) {
            return Ok(Reply {
                status: 200,
                body: json!({
                    "enabled": true,
                    "configured": false,
                    "mode": "platform",
                    "organizationRequired": true,
                    "site": null,
                    "sites": [],
                    "connections": [],
                    "reason": "organization_required",
                    "diagnostics": self.diagnostics(),
                }),
            });
        }
        match active.jira.list_connections() {
            Ok(connections) => {
                let active_connections = connections
                    .iter()
                    .filter(|connection| connection.get("status") == Some(&json!("active")))
                    .count();
                let sites: Vec<&str> = connections
                    .iter()
                    .filter(|connection| connection.get("status") == Some(&json!("active")))
                    .filter_map(|connection| connection.get("accountLabel")?.as_str())
                    .filter(|label| !label.is_empty())
                    .collect();
                let site = match sites.as_slice() {
                    [only] => json!(only),
                    _ => Value::Null,
                };
                Ok(Reply {
                    status: 200,
                    body: json!({
                        "enabled": true,
                        "configured": active_connections > 0,
                        "mode": "platform",
                        "site": site,
                        "sites": sites,
                        "connections": connections,
                        "reason": if active_connections > 0 { "ready" } else { "not_connected" },
                        "diagnostics": self.diagnostics(),
                    }),
                })
            }
            Err(err) => Ok(jira_fetch_error(err, AUTH_MESSAGE)),
        }
    }
}

impl<A: RouteAuth, J: PlatformJira, I: IntakeService, W: WorkItemLookup>
    ActivePlatform<'_, A, J, I, W>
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
        let dispatch = match self.jira.dispatch() {
            Some(resolver) => resolver.resolve(&org_id, valid.issue_ref)?,
            None => None,
        };
        let Some(dispatch) = dispatch.filter(|dispatch| {
            dispatch
                .source_id
                .as_deref()
                .is_some_and(|source| scope.source_ids.iter().any(|id| id == source))
        }) else {
            return Ok(issue_not_found());
        };
        match self.find(
            &scope,
            &org_id,
            valid.factory_project_id,
            valid.issue_ref,
            valid.identifier,
            &dispatch,
        ) {
            Ok(Some(issue)) => Ok(Reply {
                status: 200,
                body: issue_body(&issue),
            }),
            Ok(None) => Ok(issue_not_found()),
            Err(err) => Ok(jira_fetch_error(err, AUTH_MESSAGE)),
        }
    }

    /// Fetches the issue through the dispatch and keeps it only when this
    /// Factory project routes it: a label slice takes it, or a work item
    /// already exists for the issue reference.
    fn find(
        &self,
        scope: &SourceScope<'_, I>,
        org_id: &str,
        factory_project_id: &str,
        issue_ref: &str,
        identifier: &str,
        dispatch: &Dispatch,
    ) -> Result<Option<IssueRecord>, ReadError> {
        let Some(issue) = self.jira.get_issue(dispatch)? else {
            return Ok(None);
        };
        let Some(source_id) = dispatch.source_id.as_deref() else {
            return Ok(None);
        };
        let routed = scope.takes(source_id, &issue.labels)
            || match self.work_items {
                Some(work_items) => {
                    work_items.has_project_source(org_id, factory_project_id, issue_ref)?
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
        "connectionId": metadata_string(&source.metadata, "connectionId"),
        "site": metadata_string(&source.metadata, "site"),
    })
}
