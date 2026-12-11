use serde_json::{Map, Value, json};

use crate::identity::{
    FactoryAuthUser, apply_requested_organization, clear_return_to_cookie_header,
    factory_auth_user_id, percent_encode, read_return_to_cookie, return_to_cookie_header,
    sanitize_return_to, state_return_to,
};
use crate::platform_auth_host::{CUSTOM_DOMAIN_UNSUPPORTED_ERROR, PLATFORM_AUTH_PROVIDER};

pub const FACTORY_AUTH_USER_KEY: &str = "factoryAuthUser";
pub const FACTORY_INTERACTIVE_KEY: &str = "factoryInteractive";

const SESSION_FAVICON_PATHS: [&str; 4] = [
    "/favicon-session-initializing.svg",
    "/favicon-session-working.svg",
    "/favicon-session-awaiting.svg",
    "/favicon-session-error.svg",
];

pub fn is_navigation_request(path: &str, accept: Option<&str>) -> bool {
    if path.starts_with("/api/") {
        return false;
    }
    accept.unwrap_or("").contains("text/html")
}

fn is_signature_verifying_channel_webhook(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/agent-controllers/") else {
        return false;
    };
    match rest.split_once('/') {
        Some((controller, tail)) => !controller.is_empty() && tail == "channels/slack/webhook",
        None => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateDecision {
    Next,
    Redirect { location: String },
    Json { status: u16, body: Value },
}

#[allow(clippy::too_many_arguments)]
pub fn gate_decision(
    path: &str,
    method: &str,
    accept: Option<&str>,
    url_search: &str,
    user: Option<&FactoryAuthUser>,
    organization_allowed: bool,
) -> GateDecision {
    if path.starts_with("/auth/") {
        return GateDecision::Next;
    }
    if method == "POST" && (path == "/web/github/webhook" || path == "/web/gitlab/webhook") {
        return GateDecision::Next;
    }
    if method == "POST" && is_signature_verifying_channel_webhook(path) {
        return GateDecision::Next;
    }
    if method == "GET" && (path == "/connect/slack" || path.starts_with("/connect/slack/")) {
        return GateDecision::Next;
    }
    if method == "GET" && path == "/login" {
        return GateDecision::Redirect {
            location: format!("/signin{}", url_search),
        };
    }
    if path == "/signin"
        || path.starts_with("/assets/")
        || path == "/manifest.webmanifest"
        || path == "/mastra.svg"
        || path == "/pwa-192.png"
        || path == "/pwa-512.png"
        || path == "/apple-touch-icon.png"
        || (method == "GET" && SESSION_FAVICON_PATHS.contains(&path))
    {
        return GateDecision::Next;
    }
    if user.is_none() {
        if is_navigation_request(path, accept) {
            let return_to = sanitize_return_to(&format!("{path}{url_search}"));
            return GateDecision::Redirect {
                location: format!("/signin?returnTo={}", percent_encode(&return_to)),
            };
        }
        return GateDecision::Json {
            status: 401,
            body: json!({"error": "unauthorized"}),
        };
    }
    if !organization_allowed {
        return GateDecision::Json {
            status: 403,
            body: json!({"error": "organization_forbidden"}),
        };
    }
    GateDecision::Next
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthMeResponse {
    pub status: u16,
    pub body: Value,
}

#[allow(clippy::too_many_arguments)]
pub fn handle_auth_me(
    provider_name: &str,
    user: Option<&FactoryAuthUser>,
    sign_up_disabled: bool,
    custom_domain_unsupported: bool,
    telemetry_enabled: bool,
) -> AuthMeResponse {
    let mut meta = Map::new();
    meta.insert("provider".to_owned(), json!(provider_name));
    if sign_up_disabled {
        meta.insert("signUpDisabled".to_owned(), json!(true));
    }
    if custom_domain_unsupported {
        meta.insert("customDomainUnsupported".to_owned(), json!(true));
    }
    let Some(user) = user else {
        let mut body = Map::new();
        body.insert("authenticated".to_owned(), json!(false));
        body.insert("user".to_owned(), Value::Null);
        body.extend(meta);
        return AuthMeResponse {
            status: 200,
            body: Value::Object(body),
        };
    };
    let mut user_object = Map::new();
    if let Some(user_id) = factory_auth_user_id(user) {
        user_object.insert("userId".to_owned(), json!(user_id));
    }
    if let Some(email) = &user.email {
        user_object.insert("email".to_owned(), json!(email));
    }
    if let Some(name) = &user.name {
        user_object.insert("name".to_owned(), json!(name));
    }
    if let Some(avatar_url) = &user.avatar_url {
        user_object.insert("avatarUrl".to_owned(), json!(avatar_url));
    }
    if let Some(organization_id) = &user.organization_id {
        user_object.insert("organizationId".to_owned(), json!(organization_id));
    }
    let mut body = Map::new();
    body.insert("authenticated".to_owned(), json!(true));
    body.insert("telemetryEnabled".to_owned(), json!(telemetry_enabled));
    body.insert("user".to_owned(), Value::Object(user_object));
    body.extend(meta);
    AuthMeResponse {
        status: 200,
        body: Value::Object(body),
    }
}

pub fn auth_disabled_me() -> AuthMeResponse {
    AuthMeResponse {
        status: 404,
        body: json!({"authEnabled": false, "authenticated": false}),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthRoute {
    pub path: String,
    pub method: &'static str,
    pub requires_auth: bool,
}

pub fn provider_auth_routes(auth_http_handler: bool, sso_provider: bool) -> Vec<AuthRoute> {
    let mut routes = Vec::new();
    if auth_http_handler {
        routes.push(AuthRoute {
            path: "/auth/api/*".to_owned(),
            method: "ALL",
            requires_auth: false,
        });
    }
    if sso_provider {
        routes.push(AuthRoute {
            path: "/auth/login".to_owned(),
            method: "GET",
            requires_auth: false,
        });
        routes.push(AuthRoute {
            path: "/auth/callback".to_owned(),
            method: "GET",
            requires_auth: false,
        });
        routes.push(AuthRoute {
            path: "/auth/logout".to_owned(),
            method: "GET",
            requires_auth: false,
        });
    } else if auth_http_handler {
        routes.push(AuthRoute {
            path: "/auth/login".to_owned(),
            method: "GET",
            requires_auth: false,
        });
        routes.push(AuthRoute {
            path: "/auth/logout".to_owned(),
            method: "GET",
            requires_auth: false,
        });
    }
    routes
}

pub fn auth_me_route() -> AuthRoute {
    AuthRoute {
        path: "/auth/me".to_owned(),
        method: "GET",
        requires_auth: false,
    }
}

pub fn build_auth_disabled_routes() -> Vec<AuthRoute> {
    vec![auth_me_route()]
}

pub fn expand_method(method: &'static str) -> Vec<&'static str> {
    if method == "ALL" {
        vec!["GET", "POST", "PUT", "DELETE", "PATCH"]
    } else {
        vec![method]
    }
}

pub fn form_url_encode(value: &str) -> String {
    let mut encoded = String::new();
    for character in value.chars() {
        match character {
            ' ' => encoded.push('+'),
            'A'..='Z' | 'a'..='z' | '0'..='9' | '*' | '-' | '.' | '_' => encoded.push(character),
            _ => {
                for byte in character.to_string().as_bytes() {
                    encoded.push_str(&format!("%{byte:02X}"));
                }
            }
        }
    }
    encoded
}

pub fn login_state(return_to: &str, state_uuid: &str) -> String {
    format!("{state_uuid}|{}", percent_encode(return_to))
}

pub fn callback_redirect_uri(public_url: Option<&str>) -> Option<String> {
    let public_url = public_url.filter(|value| !value.is_empty())?;
    let (scheme, rest) = public_url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    Some(format!("{scheme}://{authority}/auth/callback"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginDecision {
    pub headers: Vec<(String, String)>,
    pub location: String,
    pub state: String,
    pub redirect_uri: String,
}

#[allow(clippy::too_many_arguments)]
pub fn login_decision(
    return_to_query: Option<&str>,
    custom_domain_unsupported: bool,
    public_url: Option<&str>,
    cross_site: bool,
    login_url: &str,
    login_cookies: &[String],
    state_uuid: &str,
) -> LoginDecision {
    let return_to = match return_to_query {
        Some(value) => sanitize_return_to(value),
        None => "/".to_owned(),
    };
    if custom_domain_unsupported {
        let mut location = format!("/signin?error={CUSTOM_DOMAIN_UNSUPPORTED_ERROR}");
        if return_to != "/" {
            location = format!("{location}&returnTo={}", form_url_encode(&return_to));
        }
        return LoginDecision {
            headers: Vec::new(),
            location,
            state: String::new(),
            redirect_uri: String::new(),
        };
    }
    let state = login_state(&return_to, state_uuid);
    let redirect_uri = callback_redirect_uri(public_url).unwrap_or_default();
    let mut headers: Vec<(String, String)> = Vec::new();
    for cookie in login_cookies {
        headers.push(("Set-Cookie".to_owned(), cookie.clone()));
    }
    if return_to != "/" {
        headers.push((
            "Set-Cookie".to_owned(),
            return_to_cookie_header(&return_to, cross_site),
        ));
    }
    LoginDecision {
        headers,
        location: login_url.to_owned(),
        state,
        redirect_uri,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallbackOutcome {
    Cookies(Vec<String>),
    Session {
        user_id: String,
        tokens: Value,
        session_headers: Vec<(String, String)>,
    },
    Empty,
    ProviderThrew,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackDecision {
    pub headers: Vec<(String, String)>,
    pub location: String,
    pub create_session_user_id: Option<String>,
    pub create_session_tokens: Option<Value>,
}

fn slice_chars(value: &str, count: usize) -> String {
    value.chars().take(count).collect()
}

#[allow(clippy::too_many_arguments)]
pub fn callback_decision(
    code: Option<&str>,
    state: Option<&str>,
    cookie_header: Option<&str>,
    idp_error: Option<&str>,
    idp_description: Option<&str>,
    outcome: CallbackOutcome,
    legacy_cookies: &[String],
    cross_site: bool,
) -> CallbackDecision {
    let state_return = state_return_to(state.unwrap_or(""));
    let cookie_return =
        read_return_to_cookie(cookie_header).map(|value| sanitize_return_to(&value));
    let return_to = match &cookie_return {
        Some(value) if value != "/" => value.clone(),
        _ => state_return,
    };
    let mut headers: Vec<(String, String)> = Vec::new();
    headers.push((
        "Set-Cookie".to_owned(),
        clear_return_to_cookie_header(cross_site),
    ));
    if let Some(error) = idp_error.filter(|value| !value.is_empty()) {
        let mut location = format!("/signin?error={}", form_url_encode(&slice_chars(error, 64)));
        if let Some(description) = idp_description.filter(|value| !value.is_empty()) {
            location = format!(
                "{location}&error_description={}",
                form_url_encode(&slice_chars(description, 256))
            );
        }
        if return_to != "/" {
            location = format!("{location}&returnTo={}", form_url_encode(&return_to));
        }
        return CallbackDecision {
            headers,
            location,
            create_session_user_id: None,
            create_session_tokens: None,
        };
    }
    if code.is_none_or(|value| value.is_empty()) {
        return CallbackDecision {
            headers,
            location: "/auth/login".to_owned(),
            create_session_user_id: None,
            create_session_tokens: None,
        };
    }
    let mut create_session_user_id: Option<String> = None;
    let mut create_session_tokens: Option<Value> = None;
    match outcome {
        CallbackOutcome::ProviderThrew => {
            return CallbackDecision {
                headers,
                location: "/auth/login".to_owned(),
                create_session_user_id: None,
                create_session_tokens: None,
            };
        }
        CallbackOutcome::Cookies(cookies) => {
            for cookie in &cookies {
                headers.push(("Set-Cookie".to_owned(), cookie.clone()));
            }
        }
        CallbackOutcome::Session {
            user_id,
            tokens,
            session_headers,
        } => {
            create_session_user_id = Some(user_id);
            create_session_tokens = Some(tokens);
            for (name, value) in &session_headers {
                headers.push((name.clone(), value.clone()));
            }
        }
        CallbackOutcome::Empty => {}
    }
    for cookie in legacy_cookies {
        headers.push(("Set-Cookie".to_owned(), cookie.clone()));
    }
    CallbackDecision {
        headers,
        location: return_to,
        create_session_user_id,
        create_session_tokens,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogoutDecision {
    pub headers: Vec<(String, String)>,
    pub location: String,
}

pub fn logout_decision(logout_url: Option<&str>, clear_cookies: &[String]) -> LogoutDecision {
    let mut headers: Vec<(String, String)> = Vec::new();
    for cookie in clear_cookies {
        headers.push(("Set-Cookie".to_owned(), cookie.clone()));
    }
    LogoutDecision {
        headers,
        location: logout_url.unwrap_or("/").to_owned(),
    }
}

fn cookie_list_break_ahead(value: &str, comma_index: usize) -> bool {
    let bytes = value.as_bytes();
    let mut index = comma_index + 1;
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
        index += 1;
    }
    let start = index;
    while index < bytes.len()
        && !matches!(
            bytes[index],
            b';' | b'=' | b',' | b' ' | b'\t' | b'\n' | b'\r'
        )
    {
        index += 1;
    }
    index > start && bytes.get(index) == Some(&b'=')
}

pub fn split_set_cookie_list(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, character) in value.char_indices() {
        if character == ',' && cookie_list_break_ahead(value, index) {
            parts.push(value[start..index].trim().to_owned());
            start = index + 1;
        }
    }
    parts.push(value[start..].trim().to_owned());
    parts
}

pub fn provider_clear_cookies(
    session_set_cookie: Option<&str>,
    legacy_cookies: &[String],
) -> Vec<String> {
    let mut cookies: Vec<String> = Vec::new();
    if let Some(value) = session_set_cookie.filter(|value| !value.is_empty()) {
        cookies.extend(split_set_cookie_list(value));
    }
    cookies.extend(legacy_cookies.iter().cloned());
    cookies
}

pub fn http_login_location(return_to_query: Option<&str>) -> String {
    let return_to = match return_to_query {
        Some(value) => sanitize_return_to(value),
        None => "/".to_owned(),
    };
    format!("/signin?returnTo={}", percent_encode(&return_to))
}

pub fn http_logout_decision(
    sign_out_set_cookie: &[String],
    clear_cookies: &[String],
) -> LogoutDecision {
    let mut headers: Vec<(String, String)> = Vec::new();
    for cookie in sign_out_set_cookie {
        headers.push(("Set-Cookie".to_owned(), cookie.clone()));
    }
    for cookie in clear_cookies {
        headers.push(("Set-Cookie".to_owned(), cookie.clone()));
    }
    LogoutDecision {
        headers,
        location: "/".to_owned(),
    }
}

pub fn is_organization_admin(
    user: Option<&FactoryAuthUser>,
    organizations_provider: bool,
    admin_result: Option<bool>,
    organization_id: Option<&str>,
) -> bool {
    let Some(user) = user else {
        return false;
    };
    if user.organization_id.as_deref() != organization_id {
        return false;
    }
    if !organizations_provider {
        return false;
    }
    let Some(user_id) = factory_auth_user_id(user) else {
        return false;
    };
    if user_id.is_empty() {
        return false;
    }
    admin_result.unwrap_or(false)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnsureUserOutcome {
    Stashed(FactoryAuthUser),
    NoUser,
    Forbidden,
}

pub fn ensure_factory_auth_user(
    existing: Option<FactoryAuthUser>,
    provider_present: bool,
    authenticated: Option<FactoryAuthUser>,
    token: &str,
    organization_header: Option<&str>,
    organizations_provider: bool,
    ensure_result: Option<String>,
) -> EnsureUserOutcome {
    if let Some(user) = existing {
        return EnsureUserOutcome::Stashed(user);
    }
    if !provider_present {
        return EnsureUserOutcome::NoUser;
    }
    let Some(mut user) = authenticated else {
        return EnsureUserOutcome::NoUser;
    };
    if !apply_requested_organization(
        &mut user,
        token,
        organization_header,
        organizations_provider,
        ensure_result,
    ) {
        return EnsureUserOutcome::Forbidden;
    }
    EnsureUserOutcome::Stashed(user)
}

pub fn is_factory_telemetry_enabled(provider_name: &str, telemetry_disabled: Option<&str>) -> bool {
    if provider_name != PLATFORM_AUTH_PROVIDER {
        return false;
    }
    let value = telemetry_disabled
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    !["1", "true", "yes"].contains(&value.as_str())
}

pub fn get_factory_auth_user(context: Option<&Value>) -> Option<Value> {
    context?.get(FACTORY_AUTH_USER_KEY).cloned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub sso: bool,
    pub session: bool,
    pub user: bool,
    pub credentials: bool,
    pub organizations: bool,
    pub auth_http: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn provider_capabilities(
    get_login_url: bool,
    handle_callback: bool,
    validate_session: bool,
    create_session: bool,
    get_current_user: bool,
    sign_in: bool,
    ensure_organization: bool,
    is_organization_admin_fn: bool,
    handle_auth_request: bool,
) -> ProviderCapabilities {
    ProviderCapabilities {
        sso: get_login_url && handle_callback,
        session: validate_session && create_session,
        user: get_current_user,
        credentials: sign_in,
        organizations: ensure_organization && is_organization_admin_fn,
        auth_http: handle_auth_request,
    }
}
