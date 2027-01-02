use std::{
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
use jiff::Timestamp;
use regex::Regex;
use serde_json::{Value, json};

use crate::units::add_cors;
use crate::units::contract::{ApiPrincipal, ProjectScope};

#[path = "vault-crypto.rs"]
pub(crate) mod crypto;
#[path = "vault-production.rs"]
mod production;

pub const SUBMIT_VAULT_REQUEST_PATH: &str = "/api/vault/requests/submit";
pub const SUBMIT_VAULT_REQUEST_BODY_LIMIT: usize = 4_718_592;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VaultValues {
    entries: Vec<(String, String)>,
}

impl VaultValues {
    pub fn new(entries: Vec<(String, String)>) -> Self {
        Self { entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.entries.iter().any(|(entry, _)| entry == name)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(entry, _)| entry == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    pub expires_at: Option<Timestamp>,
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
    pub values: VaultValues,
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
    TypeError(String),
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

pub fn router<V: VaultPort>(vault: Option<Arc<V>>) -> Router {
    Router::new()
        .route(SUBMIT_VAULT_REQUEST_PATH, post(submit::<V>))
        .with_state(VaultState { vault })
}

pub fn production(pool: &sqlx::PgPool) -> Router {
    router::<production::PostgresVault>(production::production_vault(pool))
}

struct SubmitBody {
    ticket: String,
    values: VaultValues,
    hosts: Option<Vec<String>>,
}

enum SubmitError {
    Status(StatusCode, String),
}

fn response_json(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut response = (status, Json(body)).into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn response_error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    response_json(status, json!({"error": message}), headers)
}

fn validation_response(issues: Vec<Value>, headers: &HeaderMap) -> Response {
    response_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": issues}),
        headers,
    )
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

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn string_issue(value: Option<&Value>, field: &str) -> Value {
    issue(
        field,
        format!("Invalid input: expected string, received {}", kind(value)),
    )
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
    let mut ticket = None;
    match object.get("ticket") {
        Some(Value::String(value)) => {
            if value.is_empty() {
                issues.push(issue(
                    "ticket",
                    "Too small: expected string to have >=1 characters",
                ));
            }
            if utf16_len(value) > 32_768 {
                issues.push(issue(
                    "ticket",
                    "Too big: expected string to have <=32768 characters",
                ));
            }
            ticket = Some(value.clone());
        }
        value => issues.push(string_issue(value, "ticket")),
    }
    let mut values = VaultValues::default();
    match object.get("values") {
        Some(Value::Object(map)) => {
            for (name, value) in map {
                let field = format!("values.{name}");
                match value {
                    Value::String(value) => {
                        if value.is_empty() {
                            issues.push(issue(
                                &field,
                                "Too small: expected string to have >=1 characters",
                            ));
                        }
                        if utf16_len(value) > 16_384 {
                            issues.push(issue(
                                &field,
                                "Too big: expected string to have <=16384 characters",
                            ));
                        }
                        values.entries.push((name.clone(), value.clone()));
                    }
                    _ => issues.push(string_issue(Some(value), &field)),
                }
            }
        }
        value => issues.push(issue(
            "values",
            format!("Invalid input: expected record, received {}", kind(value)),
        )),
    }
    let mut hosts = None;
    match object.get("hosts") {
        None => {}
        Some(Value::Array(items)) => {
            if items.is_empty() {
                issues.push(issue(
                    "hosts",
                    "Too small: expected array to have >=1 items",
                ));
            }
            if items.len() > 10 {
                issues.push(issue("hosts", "Too big: expected array to have <=10 items"));
            }
            let mut parsed = Vec::with_capacity(items.len());
            for (index, host) in items.iter().enumerate() {
                match host {
                    Value::String(host) => parsed.push(host.clone()),
                    _ => issues.push(string_issue(Some(host), &format!("hosts.{index}"))),
                }
            }
            hosts = Some(parsed);
        }
        value => issues.push(issue(
            "hosts",
            format!("Invalid input: expected array, received {}", kind(value)),
        )),
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    let Some(ticket) = ticket else {
        return Err(vec![issue("root", "Invalid request body")]);
    };
    Ok(SubmitBody {
        ticket,
        values,
        hosts,
    })
}

fn host_regex() -> Option<&'static Regex> {
    static HOST: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^((\*\.)?[a-z0-9-]+(\.[a-z0-9-]+)+\.?|[a-z0-9-]+|\[[0-9a-f:.]+\])$").ok()
    });
    HOST.as_ref()
}

fn validate_hosts(hosts: &[String]) -> Result<(), SubmitError> {
    if hosts.is_empty() || hosts.len() > 10 {
        return Err(SubmitError::Status(
            StatusCode::BAD_REQUEST,
            "A credential request needs 1 to 10 hosts".to_owned(),
        ));
    }
    for host in hosts {
        if host.len() > 253
            || !host_regex().is_some_and(|regex| regex.is_match(host))
            || host.starts_with("*.[")
        {
            let shown = host.chars().take(80).collect::<String>();
            return Err(SubmitError::Status(
                StatusCode::BAD_REQUEST,
                format!("Invalid credential request host: {shown}"),
            ));
        }
    }
    Ok(())
}

fn belongs_to(request: &VaultCredentialRequest, principal: &ApiPrincipal, project: &str) -> bool {
    request.org_id == principal.org_id()
        && request.project_id.as_deref() == Some(project)
        && request.user_id == principal.user_id()
        && request.environment_id.is_none()
        && request.agent_id.is_none()
}

async fn submit<V: VaultPort>(State(state): State<VaultState<V>>, request: Request) -> Response {
    let headers = request.headers().clone();
    let principal = request.extensions().get::<ApiPrincipal>().cloned();
    let scope = request.extensions().get::<ProjectScope>().cloned();
    let (Some(principal), Some(scope)) = (principal, scope) else {
        return response_error(
            StatusCode::UNAUTHORIZED,
            "Sign in to answer a credential request",
            &headers,
        );
    };
    if principal.require_user().is_err()
        || principal.org_id() != scope.org_id()
        || !principal.allows_project(scope.project_id())
    {
        return response_error(StatusCode::FORBIDDEN, "Access denied.", &headers);
    }
    let Some(vault) = state.vault else {
        return response_error(
            StatusCode::NOT_FOUND,
            "Credential request not found",
            &headers,
        );
    };
    let project = scope.project_id().to_string();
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
            return validation_response(
                vec![issue("body", "Invalid request body")],
                &parts.headers,
            );
        }
    };
    let submission = match validate_value(&parsed) {
        Ok(submission) => submission,
        Err(issues) => return validation_response(issues, &parts.headers),
    };
    let outcome = submit_validated(
        vault.as_ref(),
        &principal,
        &project,
        submission,
        Timestamp::now(),
    )
    .await;
    match outcome {
        Ok(grant) => response_json(
            StatusCode::OK,
            json!({"grantId": grant.id, "hosts": grant.hosts}),
            &parts.headers,
        ),
        Err(SubmitError::Status(status, message)) => {
            response_error(status, &message, &parts.headers)
        }
    }
}

async fn submit_validated<V: VaultPort>(
    vault: &V,
    principal: &ApiPrincipal,
    project: &str,
    submission: SubmitBody,
    now: Timestamp,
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
        .filter(|request| belongs_to(request, principal, project))
        .ok_or_else(|| {
            SubmitError::Status(
                StatusCode::NOT_FOUND,
                "Credential request not found".to_owned(),
            )
        })?;
    if !request.expires_at.is_some_and(|expires| expires > now) {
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
    let hosts = match submission.hosts {
        Some(hosts) => hosts,
        None => request.hosts.clone(),
    };
    validate_hosts(&hosts)?;
    let extra = hosts
        .iter()
        .filter(|host| !request.hosts.contains(host))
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
        format: match request.header {
            Some(_) => request.format.clone(),
            None => None,
        },
    };
    let created = vault.create_grant(grant).await;
    match created {
        Ok(grant) => Ok(grant),
        Err(error) => {
            if matches!(vault.answer(&request).await, Ok(true)) {
                return Err(SubmitError::Status(
                    StatusCode::CONFLICT,
                    "Credential request was already answered".to_owned(),
                ));
            }
            let message = match error {
                VaultPortError::Invalid(message) if message.starts_with("A Vault grant") => message,
                VaultPortError::TypeError(message) => message,
                VaultPortError::Invalid(_)
                | VaultPortError::Rejected
                | VaultPortError::Unavailable => "Could not store the credential".to_owned(),
            };
            Err(SubmitError::Status(StatusCode::BAD_REQUEST, message))
        }
    }
}

#[cfg(test)]
#[path = "vault-tests.rs"]
mod tests;
