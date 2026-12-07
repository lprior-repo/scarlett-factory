//! Public OAuth protected-resource metadata for Scarlett's local Factory MCP endpoint.

use std::convert::Infallible;
use std::env;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{Method, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use serde::Serialize;

use super::{Original, add_cors, factory_js_text, original};
use crate::catalog_environment::{RuntimeFiles, absolute_root, dotenv_paths};

const METADATA_PATH: &str = "/.well-known/oauth-protected-resource/mcp";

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
    let dotenv = RuntimeFiles::discover(dotenv_paths(&root)).await?;
    let metadata = if mcp_enabled {
        metadata_body(issuer)
    } else {
        None
    };
    Some(Arc::new(Configuration {
        mcp_enabled,
        dotenv,
        metadata,
    }))
}

fn metadata_body(issuer: &str) -> Option<Bytes> {
    let public_origin = match env::var("MASTRACODE_PUBLIC_URL") {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => String::from("http://localhost:4111"),
        Err(env::VarError::NotUnicode(_)) => return None,
    };
    let metadata = ProtectedResource {
        resource: format!("{}/mcp", public_origin.trim_end_matches('/')),
        authorization_servers: [issuer],
        bearer_methods_supported: ["header"],
        resource_name: "Mastra Factory",
    };
    serde_json::to_vec(&metadata).ok().map(Bytes::from)
}

pub(crate) fn discovery_mounted(configuration: Option<&Configuration>) -> bool {
    configuration.is_some_and(|config| config.metadata.is_some())
}

pub(crate) fn mount(
    router: Router,
    configuration: Option<Arc<Configuration>>,
    original: Original,
) -> Router {
    match configuration.and_then(|config| Some((config.metadata.clone()?, config))) {
        Some((metadata, config)) => router
            .route(
                METADATA_PATH,
                any(handle).with_state((metadata, config, original.clone())),
            )
            // The original router is non-strict about a trailing slash; native delegates that form.
            .route(
                &format!("{METADATA_PATH}/"),
                any(original::proxy).with_state(original),
            ),
        None => router,
    }
}

async fn handle(
    State((metadata, configuration, original)): State<(Bytes, Arc<Configuration>, Original)>,
    request: Request,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD)
        || request
            .headers()
            .get_all(header::ORIGIN)
            .iter()
            .nth(1)
            .is_some()
        || !configuration.dotenv.still_absent().await
    {
        return original::proxy(State(original), request).await;
    }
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
