//! `GET /web/integrations/platform/connect-tools` and `.../connect-tools/tools` for a Factory
//! without Mastra Platform connect setup (`factory.js:200-206`, `integrations/platform/connect/routes.js:56-147`).
//!
//! The original always mounts both routes. Authentication runs first; then, when the Factory has
//! no Platform credentials or no `MASTRA_PROJECT_ID`, the 404 `connect_tools_off` body is native.
//! For a configured Factory both routes ask the Platform for the project's connections and the
//! integration catalog concurrently, as the original does, and map Platform failures to the
//! original's error bodies. The connect-tools listing is answered natively from both answers, and the
//! tools route natively for Platform failures and for a project with no connections. Redirects, empty
//! bodies, and answers whose shape the original rejects with a TypeError still go to the original.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue};
use reqwest::{Client, RequestBuilder};
use serde_json::{Map, Value, json};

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
/// `ProblemDetail` truncation length in UTF-16 units (`@mastra/connect` `MAX_DETAIL_LENGTH`).
const MAX_DETAIL_UTF16: usize = 2000;
const CONNECT_TOOLS_PATH: &str = "/web/integrations/platform/connect-tools";
const CONNECT_TOOLS_TOOLS_PATH: &str = "/web/integrations/platform/connect-tools/tools";
const INTEGRATIONS_PATH: &str = "/v2/integrations";

/// One client for the Platform calls: no proxy, no redirects, no retries, 15s timeout.
pub(super) static PLATFORM_CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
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
    let path = request.uri().path();
    let native = if path == CONNECT_TOOLS_PATH {
        native_connect_tools(request.headers()).await
    } else if path == CONNECT_TOOLS_TOOLS_PATH {
        native_tools(request.headers()).await
    } else {
        None
    };
    match native {
        Some(response) => response,
        None => original::proxy(State(original), request).await,
    }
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
pub(super) fn is_set(name: &str) -> bool {
    launch_environment::var(name).is_some_and(|value| !value.trim().is_empty())
}

/// `process.env.NAME?.trim()`, JS whitespace included; `None` when unset or blank.
pub(super) fn trimmed_env(name: &str) -> Option<String> {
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
pub(super) struct PlatformConfig {
    base_url: String,
    access_token: String,
    authorization: HeaderValue,
    organization_id: Option<String>,
    project_id: String,
}

impl PlatformConfig {
    /// `None` when the configuration needs the original's exact handling (an unencodable project id,
    /// or a token that cannot be a header value).
    pub(super) fn from_env() -> Option<Self> {
        let access_token = trimmed_env("MASTRA_PLATFORM_ACCESS_TOKEN")
            .or_else(|| trimmed_env("MASTRA_PLATFORM_SECRET_KEY"))?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {access_token}")).ok()?;
        authorization.set_sensitive(true);
        let base_url = trimmed_env("MASTRA_INTEGRATIONS_API_URL")
            .unwrap_or_else(|| region_integrations_url().to_owned());
        let project_id = trimmed_env("MASTRA_PROJECT_ID")?;
        // Segments `encodeURIComponent` leaves unchanged; anything else goes to the original.
        if !is_plain_segment(&project_id) {
            return None;
        }
        Some(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            access_token,
            authorization,
            organization_id: trimmed_env("MASTRA_ORG_ID"),
            project_id,
        })
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    pub(super) fn connections_path(&self) -> String {
        format!("/v2/projects/{}/connections", self.project_id)
    }

    /// The Platform credentials and project headers every call carries.
    fn with_auth(&self, builder: RequestBuilder) -> RequestBuilder {
        let builder = builder
            .header(AUTHORIZATION, self.authorization.clone())
            .header("x-mastra-project-id", self.project_id.as_str());
        match self.organization_id.as_deref() {
            Some(organization_id) => builder.header("x-organization-id", organization_id),
            None => builder,
        }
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

/// A path segment `encodeURIComponent` leaves unchanged, other than the `.` and `..` segments that URL
/// parsing collapses.
fn is_plain_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte))
}

/// en-US collation, the order JS `localeCompare` gives.
fn collation() -> Option<&'static CollatorBorrowed<'static>> {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok());
    COLLATOR.as_ref()
}

/// A failed Platform call, as the original's `MastraConnectError` (or raw transport error) reads.
pub(super) struct PlatformError {
    /// `error.status`: set only once the Platform answered with a non-2xx status.
    status: Option<u16>,
    /// `error.message`.
    pub(super) message: String,
    /// `error.detail`: the redacted, truncated problem detail, when the Platform gave one.
    detail: Option<String>,
    /// The client's own timeout fired (a transport error, not a Platform answer).
    timed_out: bool,
}

/// The outcome of one Platform GET, classified the way the original's `request()` sees it.
pub(super) enum Fetched {
    /// A 2xx with a JSON body.
    Json(Value),
    /// The original resolves differently here (redirect, empty body): answered by the original.
    Delegate,
    /// The original rejects with this error.
    Failed(PlatformError),
}

/// `GET path` through the Platform client (`@mastra/connect` `request()` and `platformFetch`). `context`
/// is the original's description of the call, used in its error messages.
pub(super) async fn platform_get(
    client: &Client,
    config: &PlatformConfig,
    path: &str,
    context: &str,
) -> Fetched {
    let builder = config.with_auth(
        client
            .get(config.endpoint(path))
            .header(ACCEPT, "application/json"),
    );
    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) => return Fetched::Failed(transport_error(&error, path)),
    };
    let status = response.status();
    if status.is_redirection() {
        return Fetched::Delegate;
    }
    let body = match response.bytes().await {
        Ok(body) => body,
        Err(error) => return Fetched::Failed(transport_error(&error, path)),
    };
    if status.is_success() {
        // An empty body resolves to `undefined` in `request()`; the original then throws a TypeError.
        if body.is_empty() {
            return Fetched::Delegate;
        }
        return match serde_json::from_slice(&body) {
            Ok(value) => Fetched::Json(value),
            Err(_) => Fetched::Failed(PlatformError {
                status: None,
                message: format!("Platform returned an unparseable response body while {context}."),
                detail: None,
                timed_out: false,
            }),
        };
    }
    Fetched::Failed(http_error(
        status.as_u16(),
        &body,
        context,
        &config.access_token,
    ))
}

/// A transport failure: the client's timeout, or the undici `fetch failed` for everything else.
fn transport_error(error: &reqwest::Error, path: &str) -> PlatformError {
    let message = if error.is_timeout() {
        format!(
            "Platform request GET {path} timed out after {}ms.",
            PLATFORM_TIMEOUT.as_millis()
        )
    } else {
        "fetch failed".to_owned()
    };
    PlatformError {
        status: None,
        message,
        detail: None,
        timed_out: error.is_timeout(),
    }
}

/// `throwPlatformError()`: the status-mapped message, with the problem detail when there is one.
fn http_error(status: u16, body: &[u8], context: &str, access_token: &str) -> PlatformError {
    let (detail, code) = problem_detail(body);
    let detail = detail.map(|detail| truncate_utf16(&detail.replace(access_token, "[REDACTED]")));
    let suffix = detail
        .as_deref()
        .map_or_else(|| ".".to_owned(), |detail| format!(": {detail}"));
    let message = match status {
        401 | 403 => format!("Unauthorized while {context}{suffix}"),
        404 => format!("Not found while {context}{suffix}"),
        _ if code.as_deref() == Some("unsupported_credential_type") => {
            format!("Unsupported credential type while {context}{suffix}")
        }
        _ => format!("Platform request failed ({status}) while {context}{suffix}"),
    };
    PlatformError {
        status: Some(status),
        message,
        detail,
        timed_out: false,
    }
}

/// `readProblemDetail()` (`@mastra/connect`): the first human-readable message of a problem body,
/// and its top-level `code`. Non-object bodies carry neither.
fn problem_detail(body: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(Value::Object(data)) = serde_json::from_slice::<Value>(body) else {
        return (None, None);
    };
    let code = data.get("code").and_then(Value::as_str).map(str::to_owned);
    (first_problem_message(&data), code)
}

fn first_problem_message(data: &Map<String, Value>) -> Option<String> {
    for field in ["detail", "title", "error", "message"] {
        match data.get(field) {
            Some(Value::String(text)) if !text.is_empty() => return Some(text.clone()),
            Some(Value::Object(error)) if field == "error" => {
                if let Some(Value::String(message)) = error.get("message")
                    && !message.is_empty()
                {
                    return Some(message.clone());
                }
            }
            _ => {}
        }
    }
    if let Some(Value::Array(messages)) = data.get("errorMessages")
        && let Some(message) = messages
            .iter()
            .find_map(|entry| entry.as_str().filter(|text| !text.is_empty()))
    {
        return Some(message.to_owned());
    }
    match data.get("errors") {
        Some(Value::Array(entries)) => {
            if let Some(message) = entries.first().and_then(array_entry_message) {
                return Some(message);
            }
        }
        Some(Value::Object(errors)) => {
            if let Some((key, text)) = errors.iter().find_map(|(key, value)| {
                value
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .map(|text| (key, text))
            }) {
                return Some(format!("{key}: {text}"));
            }
        }
        _ => {}
    }
    if let Some(Value::Object(error)) = data.get("error")
        && let Some(Value::String(code)) = error.get("code")
        && !code.is_empty()
    {
        return Some(code.clone());
    }
    None
}

/// `extractFirstArrayMessage()` entry rule: `long_message` when it is a string, else `message`.
fn array_entry_message(entry: &Value) -> Option<String> {
    let Value::Object(record) = entry else {
        return None;
    };
    let message = match record.get("long_message") {
        Some(Value::String(long)) => long,
        _ => match record.get("message") {
            Some(Value::String(message)) => message,
            _ => return None,
        },
    };
    (!message.is_empty()).then(|| message.clone())
}

/// `text.length > 2000 ? text.slice(0, 2000) + "…" : text`, counting UTF-16 units as JavaScript does.
fn truncate_utf16(text: &str) -> String {
    if text.encode_utf16().count() <= MAX_DETAIL_UTF16 {
        return text.to_owned();
    }
    let mut units = 0;
    let mut kept = String::new();
    for character in text.chars() {
        units += character.len_utf16();
        if units > MAX_DETAIL_UTF16 {
            break;
        }
        kept.push(character);
    }
    kept.push('…');
    kept
}

/// `platformError()` (`routes.js:35-52`): the Platform message, status-mapped.
fn platform_error_response(error: &PlatformError, headers: &HeaderMap) -> Response {
    let message = error.detail.as_deref().unwrap_or(&error.message);
    match error.status {
        Some(409) => native_json(
            StatusCode::CONFLICT,
            json!({ "error": "session_pending", "message": message }),
            headers,
        ),
        Some(403) => native_json(
            StatusCode::FORBIDDEN,
            json!({ "error": "platform_forbidden", "message": message }),
            headers,
        ),
        _ => native_json(
            StatusCode::BAD_GATEWAY,
            json!({ "error": "platform_request_failed", "message": message }),
            headers,
        ),
    }
}

/// Whether every listed connection is a GitHub or GitLab one whose tools the default source drops
/// (`connectToolExclusion` `"source_control"`, `routes.js:100-104`), and whose catalog entry, when there is
/// one, carries no MCP capability (an MCP entry would replace the checked-in provider). A listing with no
/// connections qualifies. `None` where the listing has no plain `connections` array.
fn listed_connections_drop_all_tools(
    listed: &Value,
    catalog: &HashMap<&str, &Map<String, Value>>,
) -> Option<bool> {
    for connection in listed.get("connections")?.as_array()? {
        let integration_id = connection.get("integrationId")?.as_str()?;
        if !matches!(integration_id, "github" | "gitlab") {
            return Some(false);
        }
        let mcp = catalog
            .get(integration_id)
            .and_then(|entry| entry.get("capabilities"))
            .and_then(|capabilities| capabilities.get("mcp"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if mcp {
            return Some(false);
        }
    }
    Some(true)
}

/// Whether the catalog is a 2xx object whose `integrations` array has no `null` entries. Only
/// then does the original build its provider map; a failed catalog is handled by the caller.
fn catalog_is_usable(catalog: &Fetched) -> bool {
    match catalog {
        Fetched::Failed(_) => true,
        Fetched::Delegate => false,
        Fetched::Json(value) => value
            .as_object()
            .and_then(|object| object.get("integrations"))
            .and_then(Value::as_array)
            .is_some_and(|entries| entries.iter().all(|entry| !entry.is_null())),
    }
}

/// Runs the project connection listing and the catalog concurrently, as `Promise.all` does.
/// `listing_context` is the error context of the listing call, which differs between the two routes.
async fn fetch_listing_and_catalog(
    config: &PlatformConfig,
    listing_context: &str,
) -> Option<(Fetched, Fetched)> {
    let client = PLATFORM_CLIENT.as_ref()?;
    let connections_path = config.connections_path();
    Some(tokio::join!(
        platform_get(client, config, &connections_path, listing_context),
        platform_get(client, config, INTEGRATIONS_PATH, "listing integrations"),
    ))
}

/// The connection rows of the listing (`routes.js:76-88`), sorted by provider name. `None` where the
/// original throws or the answer has no plain shape: a connection without a string `integrationId`,
/// `id` or `status`, a non-string display name, or a listing without a `connections` array.
fn connection_rows(
    listed: &Value,
    entries: &HashMap<&str, &Map<String, Value>>,
) -> Option<Vec<Value>> {
    let collator = collation()?;
    let mut rows: Vec<(String, Value)> = Vec::new();
    for connection in listed.get("connections")?.as_array()? {
        let connection = connection.as_object()?;
        let integration_id = connection.get("integrationId")?.as_str()?;
        if matches!(integration_id, "github" | "gitlab" | "gitlab-self-hosted") {
            continue;
        }
        let entry = entries.get(integration_id).copied();
        let provider_name = match entry.and_then(|entry| entry.get("displayName")) {
            None | Some(Value::Null) => integration_id.to_owned(),
            Some(Value::String(name)) => name.clone(),
            Some(_) => return None,
        };
        let logo_url = entry
            .and_then(|entry| entry.get("logoUrl"))
            .cloned()
            .unwrap_or(Value::Null);
        let account_label = connection
            .get("accountLabel")
            .cloned()
            .unwrap_or(Value::Null);
        rows.push((
            provider_name.clone(),
            json!({
                "id": connection.get("id")?,
                "integrationId": integration_id,
                "providerName": provider_name,
                "logoUrl": logo_url,
                "accountLabel": account_label,
                "status": connection.get("status")?,
            }),
        ));
    }
    rows.sort_by(|left, right| collator.compare(&left.0, &right.0));
    Some(rows.into_iter().map(|(_, row)| row).collect())
}

/// The provider entries of the catalog, keyed by id as `routes.js:71` maps them. A failed catalog is
/// empty (`routes.js:65`). `None` where the original throws: no `integrations` array, or a `null` entry.
fn catalog_entries(catalog: &Fetched) -> Option<HashMap<&str, &Map<String, Value>>> {
    match catalog {
        Fetched::Failed(_) => Some(HashMap::new()),
        Fetched::Delegate => None,
        Fetched::Json(value) => {
            let mut entries = HashMap::new();
            for entry in value.get("integrations")?.as_array()? {
                match entry {
                    Value::Null => return None,
                    Value::Object(object) => {
                        if let Some(id) = object.get("id").and_then(Value::as_str) {
                            entries.insert(id, object);
                        }
                    }
                    _ => {}
                }
            }
            Some(entries)
        }
    }
}

/// `GET /web/integrations/platform/connect-tools` (`routes.js:60-96`). Native for Platform failures and
/// for any listing whose connections the original reads without a TypeError. `toolsSource` is `"default"`
/// because `src/mastra/index.ts` sets no `tools` option (`factory.js:1121`).
async fn native_connect_tools(request_headers: &HeaderMap) -> Option<Response> {
    let config = PlatformConfig::from_env()?;
    let context = format!("calling GET {}", config.connections_path());
    let (listed, catalog) = fetch_listing_and_catalog(&config, &context).await?;
    let listed = match listed {
        Fetched::Failed(error) => {
            warn_catalog_failure_for_connect_tools(&catalog);
            return Some(platform_error_response(&error, request_headers));
        }
        Fetched::Delegate => return None,
        Fetched::Json(value) => value,
    };
    let connections = connection_rows(&listed, &catalog_entries(&catalog)?)?;
    warn_catalog_failure_for_connect_tools(&catalog);
    Some(native_json(
        StatusCode::OK,
        json!({
            "projectId": config.project_id,
            "toolsSource": "default",
            "connections": connections,
        }),
        request_headers,
    ))
}

/// The original's `console.warn` when the catalog fails while the connections are listed.
fn warn_catalog_failure_for_connect_tools(catalog: &Fetched) {
    if let Fetched::Failed(error) = catalog {
        eprintln!(
            "MastraFactory: listing connections without provider names; the Platform catalog failed: {}",
            error.message
        );
    }
}

/// `GET /web/integrations/platform/connect-tools/tools` (`routes.js:115-147`). Native when the Platform
/// fails to list connections, or lists none; tool resolution for listed connections goes to the original.
async fn native_tools(request_headers: &HeaderMap) -> Option<Response> {
    let config = PlatformConfig::from_env()?;
    let context = format!("listing connections for project {}", config.project_id);
    let (listed, catalog) = fetch_listing_and_catalog(&config, &context).await?;
    let listed = match listed {
        Fetched::Failed(error) => {
            return Some(native_json(
                StatusCode::BAD_GATEWAY,
                json!({
                    "error": "tools_unavailable",
                    // The original races the listing against a 15s timer started first, so it wins a timeout.
                    "message": if error.timed_out {
                        "Couldn't resolve the tools: the tools didn't resolve within 15s".to_owned()
                    } else {
                        format!("Couldn't resolve the tools: {}", error.message)
                    },
                }),
                request_headers,
            ));
        }
        Fetched::Delegate => return None,
        Fetched::Json(value) => value,
    };
    if !catalog_is_usable(&catalog) {
        return None;
    }
    if !listed_connections_drop_all_tools(&listed, &catalog_entries(&catalog)?)? {
        return None;
    }
    if let Fetched::Failed(error) = &catalog {
        eprintln!(
            "[@mastra/connect] Platform catalog unavailable ({}); resolving checked-in providers only.",
            error.message
        );
    }
    Some(native_json(
        StatusCode::OK,
        json!({ "toolsSource": "default", "tools": [] }),
        request_headers,
    ))
}
