//! `GET /web/integrations/platform/connect-tools` and `.../connect-tools/tools` for a Factory
//! without Mastra Platform connect setup (`factory.js:200-206`, `integrations/platform/connect/routes.js:56-147`).
//!
//! The original always mounts both routes. Authentication runs first; then, when the Factory has
//! no Platform credentials or no `MASTRA_PROJECT_ID`, the 404 `connect_tools_off` body is native.
//! For a configured Factory, `connect-tools` is native only when the Platform lists no connections
//! for the project: the original's answer is then `{projectId, toolsSource, connections: []}`
//! with no catalog lookup needed. Every other outcome (Platform errors, listed connections,
//! and the `/tools` route, which needs tool resolution) still goes to the original.

use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use reqwest::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue};
use serde_json::{Value, json};

use super::factory_js_text;
use super::factory_request_auth::resolve_request_auth;
use super::native_json;
use crate::launch_environment;
use crate::original::{self, Original};

/// `MISSING_SETUP_MESSAGES` (`routes.js:10-13`).
const NO_CREDENTIALS_MESSAGE: &str = "This Factory has no Mastra Platform credentials. Set MASTRA_PLATFORM_SECRET_KEY or MASTRA_PLATFORM_ACCESS_TOKEN.";
const NO_PROJECT_ID_MESSAGE: &str =
    "This Factory has Mastra Platform credentials but no MASTRA_PROJECT_ID.";

/// `ConnectClient` timeout (`@mastra/connect` `platformFetch`, 15s).
const PLATFORM_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TOOLS_PATH: &str = "/web/integrations/platform/connect-tools";

/// One client for the Platform calls: no proxy, no redirects, no retries, 15s timeout.
static PLATFORM_CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(PLATFORM_TIMEOUT)
        .build()
        .ok()
});

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    if request.method() != Method::GET {
        return original::proxy(State(original), request).await;
    }
    // A caller without a tenant is refused before the setup check.
    if resolve_request_auth(&request).is_err() {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
            request.headers(),
        );
    }
    if let Some((reason, message)) = missing_setup() {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "connect_tools_off", "reason": reason, "message": message }),
            request.headers(),
        );
    }
    if request.uri().path() == CONNECT_TOOLS_PATH
        && let Some(response) = native_empty_connect_tools(request.headers()).await
    {
        return response;
    }
    original::proxy(State(original), request).await
}

/// `platformConnectSetup()` (`factory.js:200-206`): the missing piece, or `None` when configured.
fn missing_setup() -> Option<(&'static str, &'static str)> {
    if !is_set("MASTRA_PLATFORM_ACCESS_TOKEN") && !is_set("MASTRA_PLATFORM_SECRET_KEY") {
        return Some(("no_credentials", NO_CREDENTIALS_MESSAGE));
    }
    if is_set("MASTRA_PROJECT_ID") {
        None
    } else {
        Some(("no_project_id", NO_PROJECT_ID_MESSAGE))
    }
}

/// `process.env.NAME?.trim()` is non-empty (`factory.js:177-178`).
fn is_set(name: &str) -> bool {
    launch_environment::var(name).is_some_and(|value| !value.trim().is_empty())
}

/// `process.env.NAME?.trim()`, JS whitespace included; `None` when unset or blank.
fn trimmed_env(name: &str) -> Option<String> {
    launch_environment::var(name)
        .map(|value| {
            value
                .trim_matches(factory_js_text::is_whitespace)
                .to_owned()
        })
        .filter(|value| !value.is_empty())
}

/// The Platform client's configuration as `createPlatformConnectClient()` resolves it from env
/// (`@mastra/connect` `resolveClient`, `resolveIntegrationsUrl`).
struct PlatformConfig {
    base_url: String,
    authorization: HeaderValue,
    organization_id: Option<String>,
    project_id: String,
}

impl PlatformConfig {
    fn from_env() -> Option<Self> {
        let access_token = trimmed_env("MASTRA_PLATFORM_ACCESS_TOKEN")
            .or_else(|| trimmed_env("MASTRA_PLATFORM_SECRET_KEY"))?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {access_token}")).ok()?;
        authorization.set_sensitive(true);
        let base_url = trimmed_env("MASTRA_INTEGRATIONS_API_URL")
            .unwrap_or_else(|| region_integrations_url().to_owned());
        let project_id = trimmed_env("MASTRA_PROJECT_ID")?;
        // `encodeURIComponent` leaves exactly these characters alone; anything else is left to the original.
        if !project_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte))
        {
            return None;
        }
        Some(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            authorization,
            organization_id: trimmed_env("MASTRA_ORG_ID"),
            project_id,
        })
    }
}

/// `resolveIntegrationsUrl()`: `MASTRA_PLATFORM_REGION` `us`/`eu`, otherwise the global host.
fn region_integrations_url() -> &'static str {
    match launch_environment::var("MASTRA_PLATFORM_REGION")
        .map(|region| region.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("us") => "https://integrations.us.mastra.ai",
        Some("eu") => "https://integrations.eu.mastra.ai",
        _ => "https://integrations.mastra.ai",
    }
}

/// `GET /web/integrations/platform/connect-tools` answered natively when the Platform lists zero
/// connections for the project. `toolsSource` is `"default"`: `src/mastra/index.ts` sets no `tools`
/// option, so `factory.js:1121` resolves it to the default source. Returns `None` for every other
/// outcome so the original produces its exact response.
async fn native_empty_connect_tools(request_headers: &HeaderMap) -> Option<Response> {
    let config = PlatformConfig::from_env()?;
    let client = PLATFORM_CLIENT.as_ref()?;
    let mut builder = client
        .get(format!(
            "{}/v2/projects/{}/connections",
            config.base_url, config.project_id
        ))
        .header(ACCEPT, "application/json")
        .header(AUTHORIZATION, config.authorization.clone())
        .header("x-mastra-project-id", config.project_id.as_str());
    if let Some(organization_id) = config.organization_id.as_deref() {
        builder = builder.header("x-organization-id", organization_id);
    }
    let response = builder.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.bytes().await.ok()?;
    let listed: Value = serde_json::from_slice(&body).ok()?;
    let connections = listed.get("connections")?.as_array()?;
    if !connections.is_empty() {
        return None;
    }
    Some(native_json(
        StatusCode::OK,
        json!({
            "projectId": config.project_id,
            "toolsSource": "default",
            "connections": [],
        }),
        request_headers,
    ))
}
