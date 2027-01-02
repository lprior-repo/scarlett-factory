use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

#[derive(Deserialize)]
pub(super) struct TokenQuery {
    pub token: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RedirectQuery {
    pub code: Option<String>,
    pub state: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ServerInput {
    pub canonical_url: String,
}

#[derive(Deserialize)]
pub(super) struct LlmTestInput {
    pub provider: String,
    pub api_key: String,
}

#[derive(Deserialize)]
pub(super) struct LlmProviderInput {
    pub provider: String,
    pub api_key: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct LlmInput {
    pub providers: Vec<LlmProviderInput>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ObjectProvider {
    Local,
    S3,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum CredentialMode {
    Runtime,
    AccessKey,
}

impl CredentialMode {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::AccessKey => "access_key",
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ObjectStoreInput {
    pub provider: ObjectProvider,
    pub root: Option<String>,
    pub bucket: Option<String>,
    pub region: Option<String>,
    pub credential_mode: Option<CredentialMode>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub endpoint: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum SandboxProvider {
    Docker,
    Daytona,
}

#[derive(Deserialize)]
pub(super) struct SandboxInput {
    pub provider: SandboxProvider,
    pub api_key: Option<String>,
    pub allow_local: Option<bool>,
}

#[derive(Deserialize)]
pub(super) struct GithubTokenInput {
    pub token: String,
    pub username: String,
}

#[derive(Deserialize)]
pub(super) struct GithubTokenTestInput {
    pub token: String,
}

macro_rules! redacted_input_debug {
    ($($name:ident => [$($field:ident),*]),+ $(,)?) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.debug_struct(stringify!($name))
                    $(.field(stringify!($field), &self.$field))*
                    .finish_non_exhaustive()
            }
        }
    )+};
}

redacted_input_debug!(
    TokenQuery => [],
    RedirectQuery => [],
    LlmTestInput => [provider],
    LlmProviderInput => [provider],
    ObjectStoreInput => [provider, credential_mode],
    SandboxInput => [provider, allow_local],
    GithubTokenInput => [username],
    GithubTokenTestInput => [],
);

#[cfg(test)]
#[test]
fn installation_inputs_never_format_credentials() {
    fn check<T: serde::de::DeserializeOwned + std::fmt::Debug>(body: Value) {
        let request: T = serde_json::from_value(body).expect("credential input");
        assert!(!format!("{request:?} {request:#?}").contains("private-fixture"));
    }
    check::<TokenQuery>(json!({"token":"private-fixture"}));
    check::<RedirectQuery>(json!({"code":"private-fixture-code","state":"private-fixture-state"}));
    let llm = json!({"provider":"openai","api_key":"private-fixture"});
    check::<LlmTestInput>(llm.clone());
    check::<LlmProviderInput>(llm.clone());
    check::<LlmInput>(json!({"providers":[llm]}));
    check::<ObjectStoreInput>(json!({"provider":"s3","access_key_id":"private-fixture-id","secret_access_key":"private-fixture-key"}));
    check::<SandboxInput>(json!({"provider":"daytona","api_key":"private-fixture"}));
    check::<GithubTokenInput>(json!({"username":"octocat","token":"private-fixture"}));
    check::<GithubTokenTestInput>(json!({"token":"private-fixture"}));
}

#[derive(Debug, Deserialize)]
pub(super) struct AppManifestInput {
    pub owner: AppOwnerInput,
    pub app_name: String,
    pub allowed_username: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct AppOwnerInput {
    pub kind: AppOwnerKind,
    pub slug: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum AppOwnerKind {
    Personal,
    Org,
}

pub(super) fn error(status: StatusCode, detail: impl Into<String>) -> Response {
    let detail = detail.into();
    let title = status.canonical_reason().unwrap_or("Unknown");
    (
        status,
        axum::Json(json!({"errors": [{
            "status": status.as_u16().to_string(),
            "title": title,
            "detail": detail,
        }]})),
    )
        .into_response()
}

pub(super) fn invalid(detail: impl Into<String>) -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

pub(super) fn missing_step(step: &str) -> Response {
    invalid(format!("install step '{step}' is incomplete"))
}

pub(super) fn unauthorized() -> Response {
    error(StatusCode::UNAUTHORIZED, "invalid install token")
}

pub(super) fn empty_not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

pub(super) fn bare_error(status: StatusCode, detail: impl Into<String>) -> Response {
    let detail = detail.into();
    let code = (status == StatusCode::NOT_IMPLEMENTED)
        .then_some("NOT_IMPLEMENTED")
        .unwrap_or("INSTALL_ERROR");
    (status, axum::Json(json!({"error": detail, "code": code}))).into_response()
}

pub(super) fn bad_request(detail: impl Into<String>) -> Response {
    error(StatusCode::BAD_REQUEST, detail)
}

pub(super) fn conflict(detail: impl Into<String>) -> Response {
    error(StatusCode::CONFLICT, detail)
}

pub(super) fn redirect(location: String) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

pub(super) fn internal(detail: impl Into<String>) -> Response {
    let detail = detail.into();
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(json!({
            "errors": [{
                "status": "500",
                "title": "Internal Server Error",
                "detail": detail,
            }],
            "leftover_env_keys": [],
            "removed_env_keys": [],
        })),
    )
        .into_response()
}

pub(super) fn trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub(super) fn validate_public_url(value: &str, label: &str) -> Result<String, String> {
    let trimmed = value.trim();
    let parsed = Url::parse(trimmed).map_err(|error| error.to_string())?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(format!("{label} must use http or https, got {other}")),
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("{label} must include a host"))?;
    if wildcard_host(host) {
        return Err(format!("{label} must not use a wildcard host"));
    }
    if trimmed.ends_with('/') {
        return Err(format!("{label} must not end with a trailing slash"));
    }
    if parsed.path() != "/" {
        return Err(format!("{label} must not include a path"));
    }
    if parsed.query().is_some() {
        return Err(format!("{label} must not include a query string"));
    }
    if parsed.fragment().is_some() {
        return Err(format!("{label} must not include a fragment"));
    }
    Ok(trimmed.to_owned())
}

fn wildcard_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host == "0"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_unspecified())
}

pub(super) fn detect_canonical_url(headers: &HeaderMap) -> String {
    let scheme = first_header(headers, "x-forwarded-proto").unwrap_or("http");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("127.0.0.1:32276");
    format!("{scheme}://{}", sanitize_host(host))
}

fn first_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn sanitize_host(host: &str) -> String {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let end = end + 1;
        let address = &host[1..end];
        let suffix = &host[end + 1..];
        if wildcard_host(address) {
            return format!("localhost{suffix}");
        }
        return host.to_owned();
    }
    if let Some((address, port)) = host.rsplit_once(':')
        && !address.contains(':')
        && wildcard_host(address)
    {
        return format!("localhost:{port}");
    }
    if wildcard_host(host) {
        return "localhost".to_owned();
    }
    host.to_owned()
}

pub(super) fn owner(input: AppOwnerInput) -> Result<Value, String> {
    match input.kind {
        AppOwnerKind::Personal => Ok(json!({"kind": "personal"})),
        AppOwnerKind::Org => {
            let slug = input.slug.unwrap_or_default();
            let slug = slug.trim();
            if slug.is_empty() {
                return Err("organization owner requires a non-empty slug".to_owned());
            }
            Ok(json!({"kind": "org", "slug": slug}))
        }
    }
}

pub(super) fn owner_form_action(owner: &Value) -> String {
    match owner.get("kind").and_then(Value::as_str) {
        Some("org") => format!(
            "https://github.com/organizations/{}/settings/apps/new",
            owner
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or_default()
        ),
        _ => "https://github.com/settings/apps/new".to_owned(),
    }
}

pub(super) fn app_manifest(app_name: &str, server_url: &str) -> Value {
    json!({
        "name": app_name,
        "url": server_url,
        "redirect_url": format!("{server_url}/install/github/app/redirect"),
        "callback_urls": [format!("{server_url}/auth/github/callback")],
        "setup_url": format!("{server_url}/auth/github/callback"),
        "request_oauth_on_install": false,
        "public": false,
        "default_permissions": {
            "contents": "write",
            "metadata": "read",
            "pull_requests": "write",
            "checks": "write",
            "issues": "write",
            "emails": "read",
            "vulnerability_alerts": "write",
            "organization_projects": "write",
            "packages": "read"
        },
        "default_events": []
    })
}

pub(super) fn valid_manifest_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 256
        && code.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

pub(super) fn resolve_object_store(
    current_state: Option<&Value>,
    current_secrets: Option<&Value>,
    input: ObjectStoreInput,
    default_root: &str,
) -> Result<(Value, Value), String> {
    let root = trimmed(input.root);
    let bucket = trimmed(input.bucket);
    let region = trimmed(input.region);
    let access_key_id = trimmed(input.access_key_id);
    let secret_access_key = trimmed(input.secret_access_key);
    let endpoint = trimmed(input.endpoint);
    match input.provider {
        ObjectProvider::Local => {
            if bucket.is_some()
                || region.is_some()
                || input.credential_mode.is_some()
                || access_key_id.is_some()
                || secret_access_key.is_some()
                || endpoint.is_some()
            {
                return Err(
                    "Local disk does not accept S3 bucket, region, endpoint, or AWS credential fields."
                        .to_owned(),
                );
            }
            let root = root
                .or_else(|| current_root(current_state))
                .unwrap_or_else(|| default_root.to_owned());
            Ok((json!({"provider": "local", "root": root}), Value::Null))
        }
        ObjectProvider::S3 => {
            let bucket = bucket.ok_or_else(|| "Bucket is required.".to_owned())?;
            let region = region
                .ok_or_else(|| "Region is required. Use a value like us-east-1.".to_owned())?;
            let endpoint = match endpoint {
                Some(endpoint) => Some(validate_public_url(&endpoint, "S3 endpoint")?),
                None => current_endpoint(current_state),
            };
            let mode = input
                .credential_mode
                .ok_or_else(|| "Choose how Scarlett should authenticate to AWS.".to_owned())?;
            let manual = match mode {
                CredentialMode::Runtime => {
                    if access_key_id.is_some() || secret_access_key.is_some() {
                        return Err("AWS access key fields are only allowed when using manual AWS access key credentials.".to_owned());
                    }
                    Value::Null
                }
                CredentialMode::AccessKey => {
                    resolve_aws_credentials(access_key_id, secret_access_key, current_secrets)?
                }
            };
            let saved = !manual.is_null();
            let mut state = json!({
                "provider": "s3",
                "bucket": bucket,
                "region": region,
                "credential_mode": mode.wire(),
                "manual_credentials_saved": saved,
            });
            if let Some(endpoint) = endpoint {
                state["endpoint"] = Value::String(endpoint);
            }
            Ok((state, manual))
        }
    }
}

fn current_endpoint(state: Option<&Value>) -> Option<String> {
    state
        .filter(|state| state.get("provider").and_then(Value::as_str) == Some("s3"))
        .and_then(|state| state.get("endpoint"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn current_root(state: Option<&Value>) -> Option<String> {
    state
        .filter(|state| state.get("provider").and_then(Value::as_str) == Some("local"))
        .and_then(|state| state.get("root"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn resolve_aws_credentials(
    access_key_id: Option<String>,
    secret_access_key: Option<String>,
    current: Option<&Value>,
) -> Result<Value, String> {
    match (access_key_id, secret_access_key) {
        (Some(access_key_id), Some(secret_access_key)) => Ok(json!({
            "access_key_id": access_key_id,
            "secret_access_key": secret_access_key,
        })),
        (None, None) => current
            .filter(|value| {
                value.get("access_key_id").and_then(Value::as_str).is_some()
                    && value
                        .get("secret_access_key")
                        .and_then(Value::as_str)
                        .is_some()
            })
            .cloned()
            .ok_or_else(|| {
                "Enter both AWS access key fields or switch to runtime credentials.".to_owned()
            }),
        _ => Err("Enter both AWS access key fields or switch to runtime credentials.".to_owned()),
    }
}

pub(super) fn resolve_sandbox(
    current_secrets: Option<&Value>,
    input: SandboxInput,
) -> Result<(Value, Value), String> {
    let allow_local = input.allow_local.unwrap_or(true);
    match input.provider {
        SandboxProvider::Docker => Ok((
            json!({"provider": "docker", "allow_local": allow_local}),
            Value::Null,
        )),
        SandboxProvider::Daytona => {
            let api_key = trimmed(input.api_key).or_else(|| {
                current_secrets
                    .and_then(|secrets| secrets.get("api_key"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            let Some(api_key) = api_key else {
                return Err("api_key is required for daytona".to_owned());
            };
            Ok((
                json!({
                    "provider": "daytona",
                    "api_key_saved": true,
                    "allow_local": allow_local,
                }),
                json!({"api_key": api_key}),
            ))
        }
    }
}

pub(super) fn completed_steps(state: &Value) -> Vec<&'static str> {
    ["server", "object_store", "sandbox", "llm", "github"]
        .into_iter()
        .filter(|step| !state.get(*step).is_none_or(Value::is_null))
        .collect()
}

pub(super) fn session_body(
    state: &Value,
    secrets: &Value,
    headers: &HeaderMap,
    local_root: &str,
) -> Value {
    let llm_providers = secrets
        .get("llm")
        .and_then(|value| value.get("providers"))
        .and_then(Value::as_array)
        .map(|providers| {
            providers
                .iter()
                .filter_map(|provider| {
                    Some(json!({
                        "provider": provider.get("provider")?.as_str()?,
                        "configured": provider.get("api_key")?.as_str().is_some_and(|key| !key.is_empty()),
                    }))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let object_store = state.get("object_store").cloned().map(|value| {
        sanitize_fields(
            value,
            &["provider", "root", "bucket", "region", "credential_mode"],
        )
    });
    let sandbox = state
        .get("sandbox")
        .cloned()
        .map(|value| sanitize_fields(value, &["provider", "allow_local"]));
    let github = state.get("github").cloned().map(|value| {
        sanitize_fields(
            value,
            &[
                "strategy",
                "username",
                "owner",
                "app_name",
                "slug",
                "allowed_username",
            ],
        )
    });
    json!({
        "completed_steps": completed_steps(state),
        "llm": {"providers": llm_providers},
        "server": state.get("server").cloned().map(|value| {
            sanitize_fields(value, &["canonical_url"])
        }),
        "object_store": with_saved_flag(
            object_store,
            "manual_credentials_saved",
            saved(secrets.pointer("/object_store/access_key_id"))
                && saved(secrets.pointer("/object_store/secret_access_key")),
        ),
        "sandbox": with_saved_flag(
            sandbox,
            "api_key_saved",
            saved(secrets.pointer("/sandbox/api_key")),
        ),
        "github": with_github_flags(github, secrets.get("github")),
        "prefill": {
            "canonical_url": detect_canonical_url(headers),
            "object_store_local_root": local_root,
        }
    })
}

fn saved(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
}

fn sanitize_fields(value: Value, fields: &[&str]) -> Value {
    let source = value.as_object();
    let mut target = serde_json::Map::new();
    for field in fields {
        if let Some(value) = source.and_then(|source| source.get(*field)) {
            target.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(target)
}

fn with_saved_flag(value: Option<Value>, field: &str, saved: bool) -> Value {
    let mut value = value.unwrap_or(Value::Null);
    if saved && let Some(target) = value.as_object_mut() {
        target.insert(field.to_owned(), Value::Bool(true));
    } else if let Some(target) = value.as_object_mut() {
        target.insert(field.to_owned(), Value::Bool(false));
    }
    value
}

fn with_github_flags(value: Option<Value>, secrets: Option<&Value>) -> Value {
    let mut value = with_saved_flag(
        value,
        "token_saved",
        saved(secrets.and_then(|secrets| secrets.get("token"))),
    );
    if let Some(target) = value.as_object_mut() {
        target.insert(
            "app_secrets_saved".to_owned(),
            Value::Bool(
                saved(secrets.and_then(|secrets| secrets.get("client_secret")))
                    && saved(secrets.and_then(|secrets| secrets.get("pem"))),
            ),
        );
    }
    value
}

pub(super) fn llm_state(providers: &[LlmProviderInput]) -> Value {
    json!({"providers": providers.iter().map(|provider| {
        json!({"provider": provider.provider, "configured": true})
    }).collect::<Vec<_>>()})
}

pub(super) fn llm_secrets(providers: &[LlmProviderInput]) -> Value {
    json!({"providers": providers.iter().map(|provider| {
        json!({"provider": provider.provider, "api_key": provider.api_key})
    }).collect::<Vec<_>>()})
}

pub(super) fn nul_secret(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(nul_secret),
        Value::Object(map) => map.values().any(nul_secret),
        _ => false,
    }
}
