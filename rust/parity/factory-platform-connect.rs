use rig_reqwest::reqwest;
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

const NO_CREDENTIALS_MESSAGE: &str = "This Factory has no Mastra Platform credentials. Set MASTRA_PLATFORM_SECRET_KEY or MASTRA_PLATFORM_ACCESS_TOKEN.";
const NO_PROJECT_ID_MESSAGE: &str =
    "This Factory has Mastra Platform credentials but no MASTRA_PROJECT_ID.";

const PLATFORM_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_DETAIL_UTF16: usize = 2000;
const CONNECT_TOOLS_PATH: &str = "/web/integrations/platform/connect-tools";
const CONNECT_TOOLS_TOOLS_PATH: &str = "/web/integrations/platform/connect-tools/tools";
const INTEGRATIONS_PATH: &str = "/v2/integrations";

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

pub(super) fn is_set(name: &str) -> bool {
    launch_environment::var(name).is_some_and(|value| !value.trim().is_empty())
}

pub(super) fn trimmed_env(name: &str) -> Option<String> {
    launch_environment::var(name)
        .map(|value| {
            value
                .trim_matches(factory_js_text::is_whitespace)
                .to_owned()
        })
        .filter(|value| !value.is_empty())
}

pub(super) struct PlatformConfig {
    base_url: String,
    access_token: String,
    authorization: HeaderValue,
    organization_id: Option<String>,
    project_id: String,
}

impl PlatformConfig {
    pub(super) fn from_env() -> Option<Self> {
        let access_token = trimmed_env("MASTRA_PLATFORM_ACCESS_TOKEN")
            .or_else(|| trimmed_env("MASTRA_PLATFORM_SECRET_KEY"))?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {access_token}")).ok()?;
        authorization.set_sensitive(true);
        let base_url = trimmed_env("MASTRA_INTEGRATIONS_API_URL")
            .unwrap_or_else(|| region_integrations_url().to_owned());
        let project_id = trimmed_env("MASTRA_PROJECT_ID")?;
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

fn is_plain_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte))
}

fn collation() -> Option<&'static CollatorBorrowed<'static>> {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok());
    COLLATOR.as_ref()
}

pub(super) struct PlatformError {
    status: Option<u16>,
    pub(super) message: String,
    detail: Option<String>,
    timed_out: bool,
}

pub(super) enum Fetched {
    Json(Value),
    Delegate,
    Failed(PlatformError),
}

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

fn warn_catalog_failure_for_connect_tools(catalog: &Fetched) {
    if let Fetched::Failed(error) = catalog {
        eprintln!(
            "MastraFactory: listing connections without provider names; the Platform catalog failed: {}",
            error.message
        );
    }
}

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
