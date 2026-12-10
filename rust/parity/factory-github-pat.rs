//! Native `/web/github/pat` GET and DELETE: org-wide GitHub PAT status and clearing.
//!
//! Port of `integrations/github/pat.js` (`getGithubPatStatus`, `clearGithubPat`) and
//! `routes.js:539-579`. POST stays on the original until its own slice lands.

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use mastra_contracts::js_json::write_js_value;
use serde_json::{Map, Value, json};

use super::ProjectReads;
use super::factory_integration_settings_store::{self as settings, Scope};
use super::factory_request_auth::{self, RequestAuthError};
use super::native_raw_json;
use crate::original::{self, Original};

const INTEGRATION_ID: &str = "github";
/// The sentinel user id for the org-wide settings row.
const PAT_SETTINGS_USER_ID: &str = "__github_org_settings__";
const DEFAULT_FIELD: &str = "pat";
const REVIEWER_FIELD: &str = "reviewerPat";
const KIND_ERROR: &str = "kind must be 'default' or 'reviewer'";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Default,
    Reviewer,
}

impl Kind {
    fn field(self) -> &'static str {
        match self {
            Self::Default => DEFAULT_FIELD,
            Self::Reviewer => REVIEWER_FIELD,
        }
    }
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    match *request.method() {
        Method::GET => {
            let org = resolve_org(&request);
            let (parts, _) = request.into_parts();
            status_route(&storage, org, parts.headers).await
        }
        Method::DELETE => {
            let org = resolve_org(&request);
            let kind = parse_kind(&request);
            let (parts, _) = request.into_parts();
            delete_route(&storage, org, kind, parts.headers).await
        }
        _ => original::proxy(State(original), request).await,
    }
}

/// The caller's organization, or the refusal that stops the route. Resolved before any await so
/// the request body never lives across one.
fn resolve_org(request: &Request) -> Result<String, RequestAuthError> {
    factory_request_auth::resolve_request_auth(request).map(|auth| auth.org_id)
}

async fn status_route(
    storage: &ProjectReads,
    org: Result<String, RequestAuthError>,
    headers: HeaderMap,
) -> Response {
    let org_id = match org {
        Ok(org_id) => org_id,
        Err(error) => return auth_failure(error, &headers),
    };
    let (configured, reviewer_configured) = read_status(storage, &org_id).await;
    respond_status(configured, reviewer_configured, &headers)
}

async fn delete_route(
    storage: &ProjectReads,
    org: Result<String, RequestAuthError>,
    kind: Option<Kind>,
    headers: HeaderMap,
) -> Response {
    let org_id = match org {
        Ok(org_id) => org_id,
        Err(error) => return auth_failure(error, &headers),
    };
    let Some(kind) = kind else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": KIND_ERROR }),
            &headers,
        );
    };
    if clear(storage, &org_id, kind).await.is_err() {
        return internal_error();
    }
    let (configured, reviewer_configured) = read_status(storage, &org_id).await;
    respond_status(configured, reviewer_configured, &headers)
}

fn auth_failure(error: RequestAuthError, headers: &HeaderMap) -> Response {
    match error {
        RequestAuthError::AuthRequired => json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
            headers,
        ),
        RequestAuthError::OrgRequired => json_response(
            StatusCode::FORBIDDEN,
            json!({
                "error": "organization_required",
                "message": "GitHub projects require a WorkOS organization. Personal accounts cannot connect repositories.",
            }),
            headers,
        ),
    }
}

/// `parsePatKind`: an absent or `default` kind is the default token; `reviewer` is the reviewer
/// token; anything else is rejected. The first occurrence wins, as Hono's `c.req.query`.
fn parse_kind(request: &Request) -> Option<Kind> {
    let query = request.uri().query().unwrap_or_default().as_bytes();
    let value = form_urlencoded::parse(query)
        .find(|(key, _)| key == "kind")
        .map(|(_, value)| value.into_owned());
    match value.as_deref() {
        None | Some("default") => Some(Kind::Default),
        Some("reviewer") => Some(Kind::Reviewer),
        Some(_) => None,
    }
}

fn scope(org_id: &str) -> Scope<'_> {
    Scope {
        integration_id: INTEGRATION_ID,
        org_id,
        user_id: PAT_SETTINGS_USER_ID,
    }
}

/// `getGithubPatStatus`: storage or decryption failures read as "not configured".
async fn read_status(storage: &ProjectReads, org_id: &str) -> (bool, bool) {
    match settings::get(&storage.pool, &storage.sandbox_env_key, scope(org_id)).await {
        Ok(Some(Value::Object(stored))) => (
            non_empty_token(&stored, DEFAULT_FIELD),
            non_empty_token(&stored, REVIEWER_FIELD),
        ),
        Ok(Some(_) | None) | Err(_) => (false, false),
    }
}

fn non_empty_token(stored: &Map<String, Value>, field: &str) -> bool {
    matches!(stored.get(field), Some(Value::String(token)) if !token.is_empty())
}

/// `clearGithubPat`: writes only when the field is present and truthy, as the original's
/// `!existing?.[field]` check does.
async fn clear(
    storage: &ProjectReads,
    org_id: &str,
    kind: Kind,
) -> Result<(), settings::SettingsError> {
    let existing = settings::get(&storage.pool, &storage.sandbox_env_key, scope(org_id)).await?;
    let Some(Value::Object(mut stored)) = existing else {
        return Ok(());
    };
    let field = kind.field();
    if !stored.get(field).is_some_and(is_truthy) {
        return Ok(());
    }
    stored.remove(field);
    settings::save(
        &storage.pool,
        &storage.sandbox_env_key,
        scope(org_id),
        &stored,
    )
    .await
}

/// JavaScript truthiness for the JSON values a settings field can hold.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn respond_status(configured: bool, reviewer_configured: bool, headers: &HeaderMap) -> Response {
    json_response(
        StatusCode::OK,
        json!({ "configured": configured, "reviewerConfigured": reviewer_configured }),
        headers,
    )
}

/// Hono's `c.json`: the JavaScript `JSON.stringify` byte form.
fn json_response(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut text = String::new();
    write_js_value(&body, &mut text);
    native_raw_json(status, text, headers)
}

/// Hono's default error handler body for an uncaught storage failure.
fn internal_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "Internal Server Error",
    )
        .into_response()
}
