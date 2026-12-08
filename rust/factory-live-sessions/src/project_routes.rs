//! Port of the project create and delete routes of `routes/projects.js` (`ProjectRoutes`): the
//! tenant gate, the create body contract and the one-time additional-project warning, the board
//! seed, and the delete walk over each source-control integration (connections, repository
//! session retirement, connection removal), then the intake release and the build-schedule drop.
//!
//! HTTP framing stays with the host. The host supplies the request's tenant, path id and parsed
//! JSON body, and it executes the store, integration, retirement and schedule calls behind
//! [`ProjectHost`]. A host error returned from a call is the JS throw: the route surfaces it.

use serde_json::{Value, json};

use crate::session_sandbox_start::HostError;

const ADDITIONAL_PROJECT_WARNING: &str = "[Mastra Factory] Creating more than one Factory project in an organization is deprecated: each organization will have one Factory project. The project is still created; see the README \"One project per Factory\" section.";
const BOARDS_WARNING: &str = "[factory] could not store the boards of a new project:";
const SCHEDULE_WARNING: &str =
    "[factory] could not delete the environment build schedule of a deleted project:";
const MAX_NAME: usize = 200;
const MAX_DESCRIPTION: usize = 2000;
const MAX_MODEL_ID: usize = 256;
const MODEL_SCOPES: [&str; 3] = ["factory", "user", "hybrid"];

/// Who the request acts for, as the auth host resolves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tenant {
    Anonymous,
    NoOrganization,
    Member { org_id: String, user_id: String },
}

/// The validated body of `POST /web/factory/projects`, as `createProjectBodySchema` parses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateInput {
    pub name: String,
    pub description: Option<String>,
    pub default_model_id: Option<String>,
    pub model_scope: Option<String>,
}

/// A created project: its id, and the record the store returned for the response.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: String,
    pub value: Value,
}

/// A route answer. `body` is `None` for an empty response (the 204 of a delete).
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Option<Value>,
}

/// A schedule delete failure. `NotFound` is the `SCHEDULES_NOT_FOUND` error, which is expected
/// once a project's schedule is gone and so is not reported.
#[derive(Debug)]
pub enum ScheduleError {
    NotFound,
    Other(HostError),
}

/// The calls the project routes make. Store and integration calls return `HostError` when they
/// throw. `warn` receives each `console.warn` with the error message it carried, if any.
pub trait ProjectHost {
    fn project_count(&self, org_id: &str) -> Result<usize, HostError>;
    fn create_project(
        &self,
        org_id: &str,
        user_id: &str,
        input: &CreateInput,
    ) -> Result<Project, HostError>;
    fn has_boards(&self) -> bool;
    fn seed_boards(&self, org_id: &str, project_id: &str) -> Result<(), HostError>;
    fn warn(&self, message: &str, error: Option<&str>);
    fn project_exists(&self, org_id: &str, id: &str) -> Result<bool, HostError>;
    fn integration_ids(&self) -> Vec<String>;
    fn connection_ids(
        &self,
        integration: &str,
        org_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, HostError>;
    fn project_repository_ids(
        &self,
        integration: &str,
        connection_id: &str,
    ) -> Result<Vec<String>, HostError>;
    fn has_sessions(
        &self,
        integration: &str,
        project_repository_id: &str,
    ) -> Result<bool, HostError>;
    fn has_session_retirement(&self) -> bool;
    fn retire_sessions(
        &self,
        integration: &str,
        org_id: &str,
        project_repository_id: &str,
    ) -> Result<(), HostError>;
    fn delete_connection(
        &self,
        integration: &str,
        org_id: &str,
        connection_id: &str,
    ) -> Result<(), HostError>;
    /// Whether an intake release applies to the delete. The intake is readied before the answer.
    fn intake_present(&self) -> Result<bool, HostError>;
    fn delete_project(&self, org_id: &str, id: &str, release: bool) -> Result<(), HostError>;
    fn schedule_available(&self) -> bool;
    fn delete_schedule(&self, schedule_id: &str) -> Result<(), ScheduleError>;
}

/// The project routes' process-wide state: whether the additional-project warning has been shown.
#[derive(Debug, Default)]
pub struct ProjectRoutes {
    additional_warned: bool,
}

impl ProjectRoutes {
    pub fn new() -> Self {
        Self::default()
    }

    /// `POST /web/factory/projects`.
    pub fn create(
        &mut self,
        host: &impl ProjectHost,
        tenant: &Tenant,
        body: Option<&Value>,
    ) -> Result<Response, HostError> {
        let (org_id, user_id) = match scope(tenant) {
            Ok(scope) => scope,
            Err(response) => return Ok(response),
        };
        let Some(input) = body.and_then(parse_create) else {
            return Ok(error_response(400, "invalid_project"));
        };
        if host.project_count(org_id)? > 0 {
            self.warn_additional(host);
        }
        let project = host.create_project(org_id, user_id, &input)?;
        if host.has_boards()
            && let Err(error) = host.seed_boards(org_id, &project.id)
        {
            host.warn(BOARDS_WARNING, Some(&error.0));
        }
        Ok(json_response(201, json!({ "project": project.value })))
    }

    fn warn_additional(&mut self, host: &impl ProjectHost) {
        if !self.additional_warned {
            self.additional_warned = true;
            host.warn(ADDITIONAL_PROJECT_WARNING, None);
        }
    }

    /// `DELETE /web/factory/projects/:id`.
    pub fn delete(
        &self,
        host: &impl ProjectHost,
        tenant: &Tenant,
        id: Option<&str>,
    ) -> Result<Response, HostError> {
        let (org_id, _) = match scope(tenant) {
            Ok(scope) => scope,
            Err(response) => return Ok(response),
        };
        let Some(id) = id.filter(|id| is_uuid(id)) else {
            return Ok(not_found());
        };
        if !host.project_exists(org_id, id)? {
            return Ok(not_found());
        }
        for integration in host.integration_ids() {
            if let Some(blocked) = delete_integration(host, &integration, org_id, id)? {
                return Ok(blocked);
            }
        }
        let release = host.intake_present()?;
        host.delete_project(org_id, id, release)?;
        self.drop_schedule(host, id);
        Ok(Response {
            status: 204,
            body: None,
        })
    }

    fn drop_schedule(&self, host: &impl ProjectHost, project_id: &str) {
        if !host.schedule_available() {
            return;
        }
        let schedule_id = format!("schedule_factory-environment-build-{project_id}");
        match host.delete_schedule(&schedule_id) {
            Ok(()) | Err(ScheduleError::NotFound) => {}
            Err(ScheduleError::Other(error)) => {
                host.warn(SCHEDULE_WARNING, Some(&error.0));
            }
        }
    }
}

/// Deletes one integration's connections of the project. `Some(409)` when a connection's repository
/// has sessions that cannot be retired; the walk stops there, as the JS `return` does.
fn delete_integration(
    host: &impl ProjectHost,
    integration: &str,
    org_id: &str,
    project_id: &str,
) -> Result<Option<Response>, HostError> {
    for connection in host.connection_ids(integration, org_id, project_id)? {
        for project_repository in host.project_repository_ids(integration, &connection)? {
            if !retire_repository(host, integration, org_id, &project_repository)? {
                return Ok(Some(error_response(409, "session_retirement_unavailable")));
            }
        }
        host.delete_connection(integration, org_id, &connection)?;
    }
    Ok(None)
}

/// `retireProjectRepositorySessions`: true once the repository has no sessions left, or its
/// sessions were retired. False when it has sessions and no retirement coordinator is configured.
fn retire_repository(
    host: &impl ProjectHost,
    integration: &str,
    org_id: &str,
    project_repository_id: &str,
) -> Result<bool, HostError> {
    if !host.has_sessions(integration, project_repository_id)? {
        return Ok(true);
    }
    if !host.has_session_retirement() {
        return Ok(false);
    }
    host.retire_sessions(integration, org_id, project_repository_id)?;
    Ok(true)
}

/// `#resolveTenant`: the org and user of a member, or the 401 / 403 answer.
fn scope(tenant: &Tenant) -> Result<(&str, &str), Response> {
    match tenant {
        Tenant::Anonymous => Err(error_response(401, "unauthorized")),
        Tenant::NoOrganization => Err(json_response(
            403,
            json!({
                "error": "organization_required",
                "message": "Factory projects require an organization.",
            }),
        )),
        Tenant::Member { org_id, user_id } => Ok((org_id, user_id)),
    }
}

fn not_found() -> Response {
    error_response(404, "Project not found")
}

fn error_response(status: u16, error: &str) -> Response {
    json_response(status, json!({ "error": error }))
}

fn json_response(status: u16, body: Value) -> Response {
    Response {
        status,
        body: Some(body),
    }
}

/// `uuidSchema` over the path id: the canonical 8-4-4-4-12 hex shape, either case.
fn is_uuid(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    groups.len() == lengths.len()
        && groups
            .iter()
            .zip(lengths)
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `createProjectBodySchema`: `name` and `defaultModelId` are required strings when present,
/// `description` is nullable and blank clears it, and `modelScope` is one of the enum values.
/// Unknown keys are stripped, as zod does.
fn parse_create(value: &Value) -> Option<CreateInput> {
    let object = value.as_object()?;
    let name = required_text(object.get("name"), MAX_NAME)?;
    let description = nullable_text(object.get("description"), MAX_DESCRIPTION)?;
    let default_model_id = optional_model_id(object.get("defaultModelId"))?;
    let model_scope = optional_scope(object.get("modelScope"))?;
    Some(CreateInput {
        name,
        description,
        default_model_id,
        model_scope,
    })
}

/// `z.string().trim().min(1).max(max)`: the trimmed text, non-empty and within `max` UTF-16 units.
fn required_text(value: Option<&Value>, max: usize) -> Option<String> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty() && utf16_len(trimmed) <= max).then(|| trimmed.to_owned())
}

/// `nullableTrimmed(max)` with an optional default of null: absent or null is `None`, blank is
/// `None`, and anything else is the trimmed text. `None` outside the Option means invalid.
fn nullable_text(value: Option<&Value>, max: usize) -> Option<Option<String>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(text)) => {
            let trimmed = js_trim(text);
            (utf16_len(trimmed) <= max).then(|| (!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => None,
    }
}

fn optional_model_id(value: Option<&Value>) -> Option<Option<String>> {
    let Some(value) = value else {
        return Some(None);
    };
    let trimmed = js_trim(value.as_str()?);
    (utf16_len(trimmed) <= MAX_MODEL_ID && is_model_id(trimmed)).then(|| Some(trimmed.to_owned()))
}

fn optional_scope(value: Option<&Value>) -> Option<Option<String>> {
    match value {
        None => Some(None),
        Some(Value::String(scope)) if MODEL_SCOPES.contains(&scope.as_str()) => {
            Some(Some(scope.clone()))
        }
        Some(_) => None,
    }
}

/// `/^[^\s/]+\/\S(?:.*\S)?$/`: a provider with no whitespace, a slash, then a model that starts and
/// ends on a non-space character and has no line terminator in between.
fn is_model_id(value: &str) -> bool {
    let Some((provider, model)) = value.split_once('/') else {
        return false;
    };
    let first_and_last_ok = model
        .chars()
        .next()
        .zip(model.chars().last())
        .is_some_and(|(first, last)| !is_js_space(first) && !is_js_space(last));
    !provider.is_empty()
        && !provider.chars().any(is_js_space)
        && first_and_last_ok
        && !model.chars().any(is_line_terminator)
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The characters JavaScript's `\s` and `String.prototype.trim` strip.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}

/// The length JavaScript reports for a string: UTF-16 code units.
fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}
