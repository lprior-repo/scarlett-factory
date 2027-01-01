use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, LazyLock},
};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

pub const SUBMIT_VAULT_REQUEST_PATH: &str = "/api/vault/requests/submit";
pub const SUBMIT_VAULT_REQUEST_METHOD: &str = "POST";
pub const SUBMIT_VAULT_REQUEST_BODY_LIMIT: usize = 4_718_592;
pub const SCARLETT_PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, PartialEq, Eq)]
pub struct VaultCaller {
    pub org_id: String,
    pub project_id: String,
    pub environment_id: Option<String>,
    pub user_id: String,
    pub agent_id: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct VaultCredentialRequest {
    pub id: String,
    pub org_id: String,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
    pub user_id: String,
    pub agent_id: Option<String>,
    pub label: String,
    pub hosts: Vec<String>,
    pub fields: Vec<String>,
    pub expires_at: DateTime<Utc>,
    pub header: Option<String>,
    pub format: Option<String>,
}

pub struct NewVaultGrant {
    pub id: String,
    pub org_id: String,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
    pub user_id: String,
    pub delegate_agent_id: Option<String>,
    pub label: String,
    pub hosts: Vec<String>,
    pub values: BTreeMap<String, String>,
    pub header: Option<String>,
    pub format: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct VaultGrant {
    pub id: String,
    pub hosts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VaultPortError {
    Unavailable,
    Rejected,
    Invalid(String),
}

pub trait VaultPort: Send + Sync + 'static {
    fn open(
        &self,
        ticket: &str,
    ) -> impl Future<Output = Result<Option<VaultCredentialRequest>, VaultPortError>> + Send;
    fn create_grant(
        &self,
        grant: NewVaultGrant,
    ) -> impl Future<Output = Result<VaultGrant, VaultPortError>> + Send;
    fn answer(
        &self,
        request: &VaultCredentialRequest,
    ) -> impl Future<Output = Result<bool, VaultPortError>> + Send;
}

struct VaultState<V> {
    vault: Option<Arc<V>>,
}

impl<V> Clone for VaultState<V> {
    fn clone(&self) -> Self {
        Self {
            vault: self.vault.clone(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct RouteMetadata {
    pub method: &'static str,
    pub path: &'static str,
    pub body_limit: usize,
    pub requires_auth: bool,
    pub permission: &'static str,
    pub project_header: &'static str,
}

pub const SUBMIT_VAULT_REQUEST_ROUTE: RouteMetadata = RouteMetadata {
    method: SUBMIT_VAULT_REQUEST_METHOD,
    path: SUBMIT_VAULT_REQUEST_PATH,
    body_limit: SUBMIT_VAULT_REQUEST_BODY_LIMIT,
    requires_auth: true,
    permission: "agents:execute",
    project_header: SCARLETT_PROJECT_HEADER,
};

pub fn router<V: VaultPort>(vault: Option<Arc<V>>) -> Router {
    Router::new()
        .route(SUBMIT_VAULT_REQUEST_PATH, post(submit::<V>))
        .with_state(VaultState { vault })
}

#[derive(Deserialize)]
struct SubmitBody {
    ticket: String,
    values: BTreeMap<String, String>,
    hosts: Option<Vec<String>>,
}

enum SubmitError {
    Status(StatusCode, String),
}

fn response_error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    let mut response = (status, Json(json!({"error": message}))).into_response();
    response.headers_mut().extend(headers.clone());
    response
}

fn validation_response(issues: Vec<Value>, headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": "Invalid request body", "issues": issues})),
    )
        .into_response();
    response.headers_mut().extend(headers.clone());
    response
}

fn issue(field: &str, message: impl Into<String>) -> Value {
    json!({"field": field, "message": message.into()})
}

fn kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn string_issue(value: Option<&Value>, field: &str) -> Option<Value> {
    (!matches!(value, Some(Value::String(_)))).then(|| {
        issue(
            field,
            format!(
                "Invalid input: expected string, received {}",
                kind(value)
            ),
        )
    })
}

fn validate_value(body: &Value) -> Result<SubmitBody, Vec<Value>> {
    let Some(object) = body.as_object() else {
        return Err(vec![issue(
            "root",
            format!(
                "Invalid input: expected object, received {}",
                kind(Some(body))
            ),
        )]);
    };
    let mut issues = Vec::new();
    let ticket = object.get("ticket");
    if let Some(issue) = string_issue(ticket, "ticket") {
        issues.push(issue);
    } else if let Some(ticket) = ticket.and_then(Value::as_str) {
        if ticket.is_empty() {
            issues.push(issue(
                "ticket",
                "Too small: expected string to have >=1 characters",
            ));
        }
        if ticket.len() > 32_768 {
            issues.push(issue(
                "ticket",
                "Too big: expected string to have <=32768 characters",
            ));
        }
    }
    let values = object.get("values");
    match values {
        Some(Value::Object(values)) => {
            for (name, value) in values {
                let field = format!("values.{name}");
                if let Some(issue) = string_issue(Some(value), &field) {
                    issues.push(issue);
                    continue;
                }
                let value = value.as_str().unwrap_or_default();
                if value.is_empty() {
                    issues.push(issue(
                        &field,
                        "Too small: expected string to have >=1 characters",
                    ));
                }
                if value.len() > 16_384 {
                    issues.push(issue(
                        &field,
                        "Too big: expected string to have <=16384 characters",
                    ));
                }
            }
        }
        value => issues.push(issue(
            "values",
            format!(
                "Invalid input: expected record, received {}",
                kind(value)
            ),
        )),
    }
    match object.get("hosts") {
        None => {}
        Some(Value::Array(hosts)) => {
            if hosts.is_empty() {
                issues.push(issue(
                    "hosts",
                    "Too small: expected array to have >=1 items",
                ));
            }
            if hosts.len() > 10 {
                issues.push(issue(
                    "hosts",
                    "Too big: expected array to have <=10 items",
                ));
            }
            for (index, host) in hosts.iter().enumerate() {
                if let Some(issue) = string_issue(Some(host), &format!("hosts.{index}")) {
                    issues.push(issue);
                }
            }
        }
        value => issues.push(issue(
            "hosts",
            format!(
                "Invalid input: expected array, received {}",
                kind(value)
            ),
        )),
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    serde_json::from_value(body.clone()).map_err(|_| vec![issue("root", "Invalid request body")])
}

fn host_regex() -> &'static Regex {
    static HOST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^((\*\.)?[a-z0-9-]+(\.[a-z0-9-]+)+\.?|[a-z0-9-]+|\[[0-9a-f:.]+\])$")
            .unwrap_or_else(|_| unreachable!())
    });
    &HOST
}

fn validate_hosts(hosts: &[String]) -> Result<(), SubmitError> {
    if hosts.is_empty() || hosts.len() > 10 {
        return Err(SubmitError::Status(
            StatusCode::BAD_REQUEST,
            "A credential request needs 1 to 10 hosts".to_owned(),
        ));
    }
    for host in hosts {
        if host.len() > 253 || !host_regex().is_match(host) || host.starts_with("*.[") {
            let shown = host.chars().take(80).collect::<String>();
            return Err(SubmitError::Status(
                StatusCode::BAD_REQUEST,
                format!("Invalid credential request host: {shown}"),
            ));
        }
    }
    Ok(())
}

fn belongs_to(request: &VaultCredentialRequest, caller: &VaultCaller) -> bool {
    request.org_id == caller.org_id
        && request.project_id.as_deref() == Some(caller.project_id.as_str())
        && request.environment_id == caller.environment_id
        && request.user_id == caller.user_id
        && request.agent_id == caller.agent_id
}

fn project_header_status(headers: &HeaderMap, caller: &VaultCaller) -> Result<(), StatusCode> {
    let Some(value) = headers.get(SCARLETT_PROJECT_HEADER) else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let Ok(project_id) = value.to_str() else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if project_id.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    if project_id != caller.project_id {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(())
}

async fn submit<V: VaultPort>(State(state): State<VaultState<V>>, request: Request) -> Response {
    let headers = request.headers().clone();
    let caller = request.extensions().get::<VaultCaller>().cloned();
    let Some(caller) = caller else {
        return response_error(
            StatusCode::UNAUTHORIZED,
            "Sign in to answer a credential request",
            &headers,
        );
    };
    if let Err(status) = project_header_status(&headers, &caller) {
        let message = if status == StatusCode::BAD_REQUEST {
            "X-Scarlett-Project header is required"
        } else {
            "Credential request not found"
        };
        return response_error(status, message, &headers);
    }
    let Some(vault) = state.vault else {
        return response_error(
            StatusCode::NOT_FOUND,
            "Credential request not found",
            &headers,
        );
    };
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, SUBMIT_VAULT_REQUEST_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return response_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body is too large",
                &parts.headers,
            );
        }
    };
    let parsed = match serde_json::from_slice::<Value>(&bytes) {
        Ok(parsed) => parsed,
        Err(_) => {
            return response_error(StatusCode::BAD_REQUEST, "Invalid request body", &parts.headers);
        }
    };
    let submission = match validate_value(&parsed) {
        Ok(submission) => submission,
        Err(issues) => return validation_response(issues, &parts.headers),
    };
    match submit_validated(vault.as_ref(), &caller, submission, Utc::now()).await {
        Ok(grant) => {
            let mut response = (
                StatusCode::OK,
                Json(json!({"grantId": grant.id, "hosts": grant.hosts})),
            )
                .into_response();
            response.headers_mut().extend(parts.headers);
            response
        }
        Err(SubmitError::Status(status, message)) => {
            response_error(status, &message, &parts.headers)
        }
    }
}

async fn submit_validated<V: VaultPort>(
    vault: &V,
    caller: &VaultCaller,
    submission: SubmitBody,
    now: DateTime<Utc>,
) -> Result<VaultGrant, SubmitError> {
    let request = vault
        .open(&submission.ticket)
        .await
        .map_err(|_| {
            SubmitError::Status(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Credential request could not be verified; retry".to_owned(),
            )
        })?
        .filter(|request| belongs_to(request, caller))
        .ok_or_else(|| {
            SubmitError::Status(
                StatusCode::NOT_FOUND,
                "Credential request not found".to_owned(),
            )
        })?;
    if request.expires_at <= now {
        return Err(SubmitError::Status(
            StatusCode::GONE,
            "Credential request has expired".to_owned(),
        ));
    }
    let expected = request.fields.join(", ");
    if submission.values.len() != request.fields.len()
        || !request
            .fields
            .iter()
            .all(|field| submission.values.contains_key(field))
    {
        return Err(SubmitError::Status(
            StatusCode::BAD_REQUEST,
            format!("Submit exactly these fields: {expected}"),
        ));
    }
    let hosts = submission.hosts.unwrap_or_else(|| request.hosts.clone());
    validate_hosts(&hosts)?;
    let extra = hosts
        .iter()
        .filter(|host| !request.hosts.contains(*host))
        .cloned()
        .collect::<Vec<_>>();
    if !extra.is_empty() {
        return Err(SubmitError::Status(
            StatusCode::BAD_REQUEST,
            format!("Hosts were not requested: {}", extra.join(", ")),
        ));
    }
    let grant = NewVaultGrant {
        id: request.id.clone(),
        org_id: request.org_id.clone(),
        project_id: request.project_id.clone(),
        environment_id: request.environment_id.clone(),
        user_id: request.user_id.clone(),
        delegate_agent_id: request.agent_id.clone(),
        label: request.label.clone(),
        hosts: hosts.clone(),
        values: submission.values,
        header: request.header.clone(),
        format: request.header.is_some().then(|| request.format.clone()).flatten(),
    };
    let created = vault.create_grant(grant).await;
    match created {
        Ok(grant) => Ok(grant),
        Err(error) => {
            let answered = vault.answer(&request).await.unwrap_or(false);
            if answered {
                return Err(SubmitError::Status(
                    StatusCode::CONFLICT,
                    "Credential request was already answered".to_owned(),
                ));
            }
            let message = match error {
                VaultPortError::Invalid(message) => message,
                VaultPortError::Rejected | VaultPortError::Unavailable => {
                    "Could not store the credential".to_owned()
                }
            };
            Err(SubmitError::Status(StatusCode::BAD_REQUEST, message))
        }
    }
}

#[cfg(test)]
#[path = "vault-tests.rs"]
mod tests;
