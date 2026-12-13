pub mod direct;
pub mod platform;
pub mod surface;

use serde_json::{Map, Value, json};

use crate::binding_scope::{IntakeBindingRules, SourceBinding};
use crate::intake::{Dispatch, is_issue_key, is_uuid};

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

pub type RouteResult = Result<Reply, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenant {
    pub org_id: Option<String>,
}

pub trait RouteAuth {
    fn enabled(&self) -> bool;
    fn ensure_user(&self) -> Result<(), String>;
    fn tenant(&self) -> Option<Tenant>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    Auth,
    Other(String),
}

pub fn jira_fetch_error(err: ReadError, auth_message: &str) -> Reply {
    match err {
        ReadError::Auth => Reply {
            status: 409,
            body: json!({ "error": "jira_auth_failed", "message": auth_message }),
        },
        ReadError::Other(message) => Reply {
            status: 502,
            body: json!({ "error": "jira_fetch_failed", "message": message }),
        },
    }
}

pub fn resolve_org_tenant<A: RouteAuth>(auth: &A) -> Result<String, Result<Reply, String>> {
    auth.ensure_user().map_err(Err)?;
    let Some(tenant) = auth.tenant() else {
        return Err(Ok(Reply {
            status: 401,
            body: json!({ "error": "unauthorized" }),
        }));
    };
    match tenant.org_id.filter(|org| !org.is_empty()) {
        Some(org_id) => Ok(org_id),
        None => Err(Ok(Reply {
            status: 403,
            body: json!({
                "error": "organization_required",
                "message": "Jira intake requires an organization. Personal accounts cannot use Jira intake."
            }),
        })),
    }
}

pub trait IntakeService: IntakeBindingRules {
    fn ensure_ready(&self) -> Result<(), String>;
    fn get_config(&self, org_id: &str) -> Result<IntakeSelection, String>;
    fn list_bindings(&self, org_id: &str) -> Result<Vec<SourceBinding>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeSelection {
    pub enabled: bool,
    pub source_ids: Vec<String>,
}

pub trait WorkItemLookup {
    fn has_project_source(
        &self,
        org_id: &str,
        factory_project_id: &str,
        external_id: &str,
    ) -> Result<bool, ReadError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceRecord {
    pub id: String,
    pub name: String,
    pub metadata: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IssueRecord {
    pub id: String,
    pub identifier: String,
    pub title: Value,
    pub url: Value,
    pub description: Value,
    pub source_id: Option<String>,
    pub labels: Vec<String>,
}

pub trait IntakeDispatch {
    fn resolve(&self, org_id: &str, external_id: &str) -> Result<Option<Dispatch>, String>;
}

pub struct IssueQuery<'q> {
    pub identifier: &'q str,
    pub factory_project_id: Option<&'q str>,
    pub issue_ref: Option<&'q str>,
}

pub struct ValidIssue<'q> {
    pub identifier: &'q str,
    pub factory_project_id: &'q str,
    pub issue_ref: &'q str,
}

pub fn validate_issue_query<'q>(query: &IssueQuery<'q>) -> Result<ValidIssue<'q>, Reply> {
    if !is_issue_key(query.identifier) {
        return Err(bad_request("invalid_issue_identifier"));
    }
    let factory_project_id = query
        .factory_project_id
        .filter(|id| is_uuid(id))
        .ok_or_else(|| bad_request("invalid_factory_project_id"))?;
    let issue_ref = query
        .issue_ref
        .filter(|value| !value.is_empty() && utf16_len(value) <= 2048)
        .ok_or_else(|| bad_request("invalid_issue_ref"))?;
    Ok(ValidIssue {
        identifier: query.identifier,
        factory_project_id,
        issue_ref,
    })
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn bad_request(error: &str) -> Reply {
    Reply {
        status: 400,
        body: json!({ "error": error }),
    }
}

pub fn issue_not_found() -> Reply {
    Reply {
        status: 404,
        body: json!({ "error": "issue_not_found" }),
    }
}

pub fn intake_disabled() -> Reply {
    Reply {
        status: 404,
        body: json!({
            "error": "jira_intake_disabled",
            "message": "Jira intake is turned off in Settings."
        }),
    }
}

pub fn metadata_string(metadata: &Value, key: &str) -> Value {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .map_or(Value::Null, |text| json!(text))
}

pub fn issue_body(issue: &IssueRecord) -> Value {
    let mut out = Map::new();
    out.insert("identifier".to_owned(), json!(issue.identifier));
    out.insert("title".to_owned(), issue.title.clone());
    out.insert("url".to_owned(), issue.url.clone());
    out.insert("description".to_owned(), issue.description.clone());
    Value::Object(out)
}

pub fn identifier_matches(issue: &IssueRecord, identifier: &str) -> bool {
    issue.identifier.to_uppercase() == identifier.to_uppercase()
}

pub fn project_scope<'a, I: IntakeService>(
    intake: &'a I,
    org_id: &str,
    factory_project_id: &str,
    selected: &[String],
) -> Result<crate::binding_scope::SourceScope<'a, I>, String> {
    let bindings = intake.list_bindings(org_id)?;
    Ok(crate::binding_scope::scope_jira_sources_to_project(
        intake,
        &bindings,
        factory_project_id,
        selected,
    ))
}
