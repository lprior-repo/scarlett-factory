//! `GET /web/jira/status` in Mastra Platform mode (`integrations/platform/jira/routes.js:47-93`).
//!
//! The project's Platform connections answer the status. Platform listing failures map to the
//! original's `jira_fetch_failed` bodies. A Platform configuration the client cannot encode, and a
//! Platform answer the client cannot classify (`Fetched::Delegate`), go to the original.

use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use reqwest::Client;
use serde_json::{Value, json};

use super::factory_platform_connect::{
    Fetched, PLATFORM_CLIENT, PlatformConfig, is_set, platform_get, trimmed_env,
};
use super::factory_request_auth::{RequestAuthError, resolve_request_auth};
use super::native_json;

/// `ConnectClient` error for a missing project id (`@mastra/connect` `resolveProjectId`).
const MISSING_PROJECT_MESSAGE: &str = "Missing Mastra project id: set MASTRA_PROJECT_ID, or pass projectId to the ConnectClient or the call.";

/// What the route does with a request. Built synchronously, so no borrow of the request lives
/// across an await point.
pub(super) enum Plan {
    /// Answered without a Platform call.
    Respond(Response),
    /// Answered by the original.
    Delegate,
    /// Lists the project's connections, then answers.
    List(Listing),
}

pub(super) struct Listing {
    headers: HeaderMap,
    project_id: String,
    config: PlatformConfig,
    client: &'static Client,
}

pub(super) fn plan(request: &Request) -> Plan {
    if request.method() != Method::GET {
        return Plan::Delegate;
    }
    let headers = request.headers();
    if !is_set("MASTRA_PLATFORM_ACCESS_TOKEN") && !is_set("MASTRA_PLATFORM_SECRET_KEY") {
        return Plan::Delegate;
    }
    match resolve_request_auth(request) {
        Ok(_) => {}
        Err(RequestAuthError::AuthRequired) => {
            return Plan::Respond(native_json(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "unauthorized", "reason": "auth_required" }),
                headers,
            ));
        }
        Err(RequestAuthError::OrgRequired) => {
            return Plan::Respond(native_json(
                StatusCode::OK,
                json!({
                    "enabled": true,
                    "configured": false,
                    "mode": "platform",
                    "organizationRequired": true,
                    "site": null,
                    "sites": [],
                    "connections": [],
                    "reason": "organization_required",
                    "diagnostics": diagnostics(),
                }),
                headers,
            ));
        }
    }
    let Some(project_id) = trimmed_env("MASTRA_PROJECT_ID") else {
        return Plan::Respond(jira_fetch_failed(MISSING_PROJECT_MESSAGE, headers));
    };
    let Some(config) = PlatformConfig::from_env() else {
        return Plan::Delegate;
    };
    let Some(client) = PLATFORM_CLIENT.as_ref() else {
        return Plan::Delegate;
    };
    Plan::List(Listing {
        headers: headers.clone(),
        project_id,
        config,
        client,
    })
}

impl Listing {
    /// `None` when the original must answer.
    pub(super) async fn respond(self) -> Option<Response> {
        let context = format!("listing connections for project {}", self.project_id);
        let path = self.config.connections_path();
        match platform_get(self.client, &self.config, &path, &context).await {
            Fetched::Delegate => None,
            Fetched::Failed(error) => Some(jira_fetch_failed(&error.message, &self.headers)),
            Fetched::Json(mut listed) => {
                let Some(Value::Array(connections)) =
                    listed.get_mut("connections").map(Value::take)
                else {
                    return Some(jira_fetch_failed(
                        &format!(
                            "Platform returned an unexpected connection list shape for project {}.",
                            self.project_id
                        ),
                        &self.headers,
                    ));
                };
                Some(native_json(
                    StatusCode::OK,
                    status_body(connections),
                    &self.headers,
                ))
            }
        }
    }
}

/// The configured-project body (`routes.js:81-92`).
fn status_body(connections: Vec<Value>) -> Value {
    let connections: Vec<Value> = connections
        .into_iter()
        .filter(|c| c.get("integrationId") == Some(&json!("jira")))
        .map(project_connection)
        .collect();
    let is_active = |connection: &Value| connection.get("status") == Some(&json!("active"));
    let active_count = connections.iter().filter(|c| is_active(c)).count();
    let sites: Vec<&str> = connections
        .iter()
        .filter(|c| is_active(c))
        .filter_map(|c| c.get("accountLabel")?.as_str())
        .filter(|label| !label.is_empty())
        .collect();
    let site = match sites.as_slice() {
        [only] => json!(only),
        _ => Value::Null,
    };
    let reason = if active_count > 0 {
        "ready"
    } else {
        "not_connected"
    };
    json!({
        "enabled": true,
        "configured": active_count > 0,
        "mode": "platform",
        "site": site,
        "sites": sites,
        "connections": connections,
        "reason": reason,
        "diagnostics": diagnostics(),
    })
}

/// The original answers each connection with these six fields only; a field the Platform
/// connection lacks is omitted, as `JSON.stringify` omits undefined.
fn project_connection(connection: Value) -> Value {
    const FIELDS: [&str; 6] = [
        "id",
        "integrationId",
        "status",
        "accountLabel",
        "resourceId",
        "connectedAt",
    ];
    let Value::Object(mut fields) = connection else {
        return connection;
    };
    let mut projected = serde_json::Map::with_capacity(FIELDS.len());
    for field in FIELDS {
        if let Some(value) = fields.remove(field) {
            projected.insert(field.to_owned(), value);
        }
    }
    Value::Object(projected)
}

/// `diagnostics()` (`routes.js:45-49`) with the parity app's wiring: Jira and factory auth configured.
fn diagnostics() -> Value {
    json!({
        "jiraConfigured": true,
        "factoryAuthEnabled": true,
        "appDbConfigured": true,
    })
}

fn jira_fetch_failed(message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({ "error": "jira_fetch_failed", "message": message }),
        headers,
    )
}
