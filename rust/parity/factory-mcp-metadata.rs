//! Public OAuth protected-resource metadata for Scarlett's local Factory MCP endpoint.

use std::convert::Infallible;
use std::env;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use serde::Serialize;

use super::{Original, add_cors, factory_health, factory_js_text, factory_request_gate, original};
use crate::catalog_environment::{RuntimeFiles, absolute_root, dotenv_paths};

const METADATA_PATH: &str = "/.well-known/oauth-protected-resource/mcp";
const MCP_PATH: &str = "/mcp";

#[derive(Serialize)]
struct ProtectedResource<'a> {
    resource: String,
    authorization_servers: [&'a str; 1],
    bearer_methods_supported: [&'static str; 1],
    resource_name: &'static str,
}

pub(crate) struct Configuration {
    pub(super) mcp_enabled: bool,
    pub(super) dotenv: RuntimeFiles<3>,
    metadata: Option<Bytes>,
    challenge: Option<HeaderValue>,
}

pub(crate) async fn discover(original_root: &Path) -> Option<Arc<Configuration>> {
    // Scarlett uses LocalFactoryAuth (no implicit Platform issuer). If the
    // original loads any dotenv file, leave the process configuration to it.
    let issuer = match env::var("MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER") {
        Ok(issuer) => issuer,
        Err(env::VarError::NotPresent) => String::new(),
        Err(env::VarError::NotUnicode(_)) => return None,
    };
    let issuer = issuer.trim_matches(factory_js_text::is_whitespace);
    let mcp_enabled = !issuer.is_empty();
    let root = absolute_root(original_root)?;
    let dotenv = RuntimeFiles::load(dotenv_paths(&root)).await;
    let (metadata, challenge) = match (mcp_enabled, public_origin()) {
        (true, Some(origin)) => (metadata_body(issuer, &origin), challenge_header(&origin)),
        _ => (None, None),
    };
    Some(Arc::new(Configuration {
        mcp_enabled,
        dotenv,
        metadata,
        challenge,
    }))
}

fn public_origin() -> Option<String> {
    match env::var("MASTRACODE_PUBLIC_URL") {
        Ok(value) => Some(value.trim_end_matches('/').to_owned()),
        Err(env::VarError::NotPresent) => Some(String::from("http://localhost:4111")),
        Err(env::VarError::NotUnicode(_)) => None,
    }
}

fn metadata_body(issuer: &str, public_origin: &str) -> Option<Bytes> {
    let metadata = ProtectedResource {
        resource: format!("{public_origin}{MCP_PATH}"),
        authorization_servers: [issuer],
        bearer_methods_supported: ["header"],
        resource_name: "Mastra Factory",
    };
    serde_json::to_vec(&metadata).ok().map(Bytes::from)
}

fn challenge_header(public_origin: &str) -> Option<HeaderValue> {
    HeaderValue::from_str(&format!(
        "Bearer resource_metadata=\"{public_origin}{METADATA_PATH}\""
    ))
    .ok()
}

pub(crate) fn discovery_mounted(configuration: Option<&Configuration>) -> bool {
    configuration.is_some_and(|config| config.metadata.is_some())
}

pub(crate) fn routes_enabled(configuration: Option<&Configuration>) -> bool {
    configuration.is_some_and(|config| config.mcp_enabled)
}

pub(crate) fn mount(
    router: Router,
    configuration: Option<Arc<Configuration>>,
    original: Original,
) -> Router {
    let Some(config) = configuration else {
        return router;
    };
    let (Some(metadata), Some(challenge)) = (config.metadata.clone(), config.challenge.clone())
    else {
        return router;
    };
    router
        .route(
            METADATA_PATH,
            any(handle).with_state((metadata, config.clone(), original.clone())),
        )
        // The original router is non-strict about a trailing slash, but it never serves metadata there.
        .route(&format!("{METADATA_PATH}/"), any(trailing_slash))
        .route(
            MCP_PATH,
            any(mcp_challenge).with_state((challenge, config, original)),
        )
}

fn duplicate_origin(request: &Request) -> bool {
    request
        .headers()
        .get_all(header::ORIGIN)
        .iter()
        .nth(1)
        .is_some()
}

async fn handle(
    State((metadata, configuration, original)): State<(Bytes, Arc<Configuration>, Original)>,
    request: Request,
) -> Response {
    if duplicate_origin(&request) || !configuration.dotenv.still_absent().await {
        return original::proxy(State(original), request).await;
    }
    match *request.method() {
        Method::GET | Method::HEAD => {
            let body = if request.method() == Method::HEAD {
                // The pinned Hono server sends neither a body nor Content-Length for HEAD.
                Body::from_stream(futures_util::stream::empty::<Result<Bytes, Infallible>>())
            } else {
                Body::from(metadata)
            };
            let mut response = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
            add_cors(request.headers(), response.headers_mut());
            response
        }
        Method::OPTIONS => factory_health::options(request.headers()),
        _ => not_found_with_cors(&request),
    }
}

async fn trailing_slash(request: Request) -> Response {
    not_found_with_cors(&request)
}

// The pinned Hono CORS middleware decorates every response on the metadata path, including 404s.
fn not_found_with_cors(request: &Request) -> Response {
    let mut response = factory_request_gate::not_found(request);
    add_cors(request.headers(), response.headers_mut());
    response
}

// Unauthenticated MCP requests get the challenge; any Authorization header is token verification.
async fn mcp_challenge(
    State((challenge, configuration, original)): State<(HeaderValue, Arc<Configuration>, Original)>,
    request: Request,
) -> Response {
    if request.headers().contains_key(header::AUTHORIZATION)
        || duplicate_origin(&request)
        || !configuration.dotenv.still_absent().await
    {
        return original::proxy(State(original), request).await;
    }
    let mut response = (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"error":"unauthorized"}"#,
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, challenge);
    add_cors(request.headers(), response.headers_mut());
    response
}
