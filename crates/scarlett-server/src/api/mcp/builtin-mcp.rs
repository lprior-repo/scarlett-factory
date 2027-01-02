use super::contract::error::ApiError;
use super::contract::principal::ApiPrincipal;
use super::{health, native_json};
use crate::launch_environment;
use axum::{
    Extension, Router,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use ring::hmac;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{path::PathBuf, sync::Arc};

#[path = "mcp-card.rs"]
pub(super) mod card;
#[path = "builtin-mcp-catalogue.rs"]
mod catalogue;
#[path = "mcp-events.rs"]
mod events;
#[path = "mcp-legacy-sse.rs"]
mod legacy_sse;
#[path = "mcp-modern.rs"]
mod modern;
#[path = "mcp-project.rs"]
pub(super) mod project;
#[path = "builtin-mcp-protocol.rs"]
mod protocol;
#[path = "mcp-registry.rs"]
pub(super) mod registry;
#[path = "mcp-remote.rs"]
pub(in crate::units) mod remote;
#[path = "mcp-sdk.rs"]
mod sdk;
#[path = "mcp-resources.rs"]
mod resources;
#[path = "mcp-tasks.rs"]
pub(in crate::units) mod tasks;

const ROOT: &str = "/.well-known/oauth-protected-resource";
const SUFFIX: &str = "/.well-known/oauth-protected-resource/api/mcp";
const CHALLENGE: &[u8] = b"scarlett-builtin-mcp";

struct Protection {
    signature: hmac::Tag,
    metadata: Value,
    challenge: HeaderValue,
    origin: String,
}

pub(crate) struct HostOptions {
    pub(crate) test_emit: bool,
    pub(crate) card: bool,
    pub(crate) artifact_store: Option<PathBuf>,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            test_emit: false,
            card: true,
            artifact_store: None,
        }
    }
}

pub(crate) struct Settings {
    protection: Option<Protection>,
    read_only: bool,
    dev_only: bool,
    host: HostOptions,
    operator_project: Option<uuid::Uuid>,
}

fn flag(value: &str) -> bool {
    value == "1" || value.eq_ignore_ascii_case("true")
}

fn public_origin(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return None;
    }
    if url.scheme() != "https"
        && !(url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

impl Settings {
    pub(crate) fn new(
        token: Option<&str>,
        origin: &str,
        issuer: Option<&str>,
        read_only: bool,
        dev_only: bool,
    ) -> Option<Self> {
        let protection = match token {
            Some(token) => {
                if token.len() < 32 || !token.bytes().all(|c| c.is_ascii_graphic()) {
                    return None;
                }
                let origin = public_origin(origin)?;
                let mut metadata = json!({"resource":format!("{origin}/api/mcp"),"bearer_methods_supported":["header"]});
                if let Some(issuer) = issuer {
                    public_origin(issuer)?;
                    metadata["authorization_servers"] = json!([issuer]);
                }
                let challenge = HeaderValue::from_str(&format!(
                    "Bearer resource_metadata=\"{origin}{SUFFIX}\""
                ))
                .ok()?;
                let signature = hmac::sign(
                    &hmac::Key::new(hmac::HMAC_SHA256, CHALLENGE),
                    token.as_bytes(),
                );
                Some(Protection {
                    signature,
                    metadata,
                    challenge,
                    origin,
                })
            }
            None if issuer.is_some() => return None,
            None => None,
        };
        Some(Self {
            protection,
            read_only,
            dev_only,
            host: HostOptions::default(),
            operator_project: None,
        })
    }

    pub(crate) fn hosted_with(mut self, host: HostOptions) -> Self {
        self.host = host;
        self
    }
    pub(crate) fn with_operator_project(mut self, id: Option<&str>) -> Option<Self> {
        self.operator_project = match id {
            None => None,
            Some(value) => match uuid::Uuid::parse_str(value) {
                Ok(project) => Some(project),
                Err(_) => {
                    tracing::error!("SCARLETT_MCP_PROJECT_ID is not a valid UUID");
                    return None;
                }
            },
        };
        Some(self)
    }
}

fn explicitly_disabled() -> bool {
    launch_environment::var("SCARLETT_BUILTIN_MCP_ENABLED").is_some_and(|value| !flag(&value))
}

pub(crate) fn discover(port: u16) -> Option<Settings> {
    let setting = launch_environment::var("SCARLETT_BUILTIN_MCP_ENABLED");
    let token = launch_environment::var("SCARLETT_MCP_BEARER_TOKEN");
    let dev = launch_environment::var("SCARLETT_DEV").is_some_and(|value| flag(&value));
    if !setting.as_deref().map_or(dev || token.is_some(), flag) {
        return None;
    }
    let origin = launch_environment::var("SCARLETT_PUBLIC_URL")
        .unwrap_or_else(|| format!("http://localhost:{port}"));
    Settings::new(
        token.as_deref(),
        &origin,
        launch_environment::var("SCARLETT_FACTORY_MCP_AUTHORIZATION_SERVER").as_deref(),
        launch_environment::var("SCARLETT_BUILTIN_MCP_READ_ONLY").is_some_and(|value| flag(&value)),
        setting.is_none(),
    )
    .and_then(|settings| {
        settings
            .with_operator_project(launch_environment::var("SCARLETT_MCP_PROJECT_ID").as_deref())
    })
    .map(|settings| {
        settings.hosted_with(HostOptions {
            test_emit: registry::dev_emit(),
            card: !launch_environment::var("SCARLETT_MCP_CARD")
                .is_some_and(|value| value == "0" || value.eq_ignore_ascii_case("false")),
            artifact_store: launch_environment::var("SCARLETT_ARTIFACT_STORE")
                .filter(|root| !root.is_empty())
                .map(PathBuf::from),
        })
    })
}

pub(super) struct Server {
    settings: Settings,
    routes: Router,
    release_date: String,
    events: Arc<events::EventLog>,
    legacy_sessions: Arc<legacy_sse::Sessions>,
}

pub(crate) fn mount(router: Router, settings: Option<Settings>) -> Router {
    match settings {
        Some(settings) => {
            let routes = router.clone();
            let release_date =
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            router.layer(Extension(Arc::new(Server {
                settings,
                routes,
                release_date,
                events: Arc::new(events::EventLog::new()),
                legacy_sessions: Arc::default(),
            })))
        }
        None => router,
    }
}

pub(crate) fn discovery_path(path: &str) -> bool {
    matches!(path, ROOT | SUFFIX)
}

pub(super) fn challenge(request: &Request) -> HeaderValue {
    request
        .extensions()
        .get::<Arc<Server>>()
        .and_then(|server| server.settings.protection.as_ref())
        .map_or_else(
            || HeaderValue::from_static("Bearer"),
            |protection| protection.challenge.clone(),
        )
}

pub(super) fn configured(view: crate::request_view::RequestView<'_>) -> bool {
    view.extensions
        .get::<Arc<Server>>()
        .is_some_and(|server| server.settings.protection.is_some())
}

fn operator_token_valid_headers(
    headers: &axum::http::HeaderMap,
    protection: &Protection,
) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some((scheme, token)) = values
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
    else {
        return false;
    };
    values.next().is_none()
        && scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && hmac::verify(
            &hmac::Key::new(hmac::HMAC_SHA256, CHALLENGE),
            token.as_bytes(),
            protection.signature.as_ref(),
        )
        .is_ok()
}

async fn operator_project_org(pool: &PgPool, project_id: uuid::Uuid) -> Result<String, ApiError> {
    sqlx::query_scalar::<_, String>("SELECT org_id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, "operator project lookup failed");
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Project lookup failed")
        })?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "Project not found.",
                "project_not_found",
            )
        })
}

pub(super) async fn operator_principal(
    headers: axum::http::HeaderMap,
    server: Arc<Server>,
    pool: &PgPool,
) -> Result<Option<ApiPrincipal>, ApiError> {
    let Some(protection) = server.settings.protection.as_ref() else {
        return Ok(None);
    };
    if !operator_token_valid_headers(&headers, protection) {
        return Ok(None);
    }
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if let Some(origin) = origins.next() {
        if origins.next().is_some()
            || origin.to_str().ok() != Some(protection.origin.as_str())
        {
            return Err(ApiError::unauthorized());
        }
    }
    let project_id = server.settings.operator_project;
    let org_id = match project_id {
        Some(id) => operator_project_org(pool, id).await?,
        None => "local".to_owned(),
    };
    Ok(Some(ApiPrincipal::operator(project_id, org_id)))
}

pub(super) fn descriptor(request: &Request) -> Value {
    let Some(server) = request.extensions().get::<Arc<Server>>() else {
        let reason = if explicitly_disabled() {
            "config"
        } else {
            "production-without-auth"
        };
        return json!({"enabled":false,"disabledReason":reason});
    };
    let auth = if server.settings.protection.is_some() {
        json!({"type":"protected","provider":"operator"})
    } else {
        json!({"type":"open","devOnly":server.settings.dev_only})
    };
    json!({"enabled":true,"path":"/api/mcp","mcpPackageInstalled":true,"toolsets":["agents","workflows","tools"],"readOnly":server.settings.read_only,"auth":auth})
}

pub(super) async fn handle(request: Request) -> Response {
    let headers = request.headers();
    if request.method() == Method::OPTIONS {
        return health::options(headers);
    }
    let missing = || native_json(StatusCode::NOT_FOUND, json!({"error":"Not Found"}), headers);
    let Some(server) = request.extensions().get::<Arc<Server>>().cloned() else {
        return missing();
    };
    if discovery_path(request.uri().path()) {
        let Some(auth) = &server.settings.protection else {
            return missing();
        };
        let mut response = native_json(StatusCode::OK, auth.metadata.clone(), headers);
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    }
    if let Err(response) = authorize(&request, &server) {
        return response;
    }
    transport(request, &server).await
}

fn authorize(request: &Request, server: &Server) -> Result<(), Response> {
    if request.extensions().get::<ApiPrincipal>().is_some() {
        return Ok(());
    }
    let mut response = native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error":"unauthorized"}),
        request.headers(),
    );
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, challenge(request));
    Err(response)
}

async fn transport(request: Request, server: &Server) -> Response {
    if request.method() != Method::POST {
        return protocol::method_not_allowed(request.headers());
    }
    if sdk::accepts(&request) {
        return sdk::serve(request, server).await;
    }
    let context = protocol::Context::new(server, &request);
    protocol::handle_post(request, &context).await
}
