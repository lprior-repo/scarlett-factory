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

pub(crate) struct Metadata {
    body: Bytes,
    dotenv: RuntimeFiles<3>,
}

pub(crate) async fn discover(original_root: &Path) -> Option<Metadata> {
    let (issuer, public_origin) = process_configuration()?;
    let issuer = issuer.trim_matches(factory_js_text::is_whitespace);
    if issuer.is_empty() {
        return None;
    }
    let root = absolute_root(original_root)?;
    let dotenv = RuntimeFiles::discover(dotenv_paths(&root)).await?;
    let metadata = ProtectedResource {
        resource: format!("{}/mcp", public_origin.trim_end_matches('/')),
        authorization_servers: [issuer],
        bearer_methods_supported: ["header"],
        resource_name: "Mastra Factory",
    };
    let body = Bytes::from(serde_json::to_vec(&metadata).ok()?);
    Some(Metadata { body, dotenv })
}

pub(crate) fn mount(router: Router, metadata: Option<Metadata>, original: Original) -> Router {
    match metadata {
        Some(metadata) => router.route(
            METADATA_PATH,
            any(handle).with_state((Arc::new(metadata), original)),
        ),
        None => router,
    }
}

fn process_configuration() -> Option<(String, String)> {
    // LocalFactoryAuth does not have a Platform issuer default. The original starts
    // from its own environment files if present; never open them or guess their values.
    let issuer = env::var("MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER").ok()?;
    let public_origin = match env::var("MASTRACODE_PUBLIC_URL") {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => String::from("http://localhost:4111"),
        Err(env::VarError::NotUnicode(_)) => return None,
    };
    Some((issuer, public_origin))
}

async fn handle(
    State((metadata, original)): State<(Arc<Metadata>, Original)>,
    request: Request,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD)
        || request
            .headers()
            .get_all(header::ORIGIN)
            .iter()
            .nth(1)
            .is_some()
        || !metadata.dotenv.still_absent().await
    {
        return original::proxy(State(original), request).await;
    }
    let body = if request.method() == Method::HEAD {
        // The pinned Hono server sends neither a body nor Content-Length for HEAD.
        Body::from_stream(futures_util::stream::empty::<Result<Bytes, Infallible>>())
    } else {
        Body::from(metadata.body.clone())
    };
    let mut response = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    add_cors(request.headers(), response.headers_mut());
    response
}
