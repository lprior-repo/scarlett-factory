//! Native safe catalogs for the configured Mastra processor and embedder lists.
// OAuth, connection mutations, health checks, and processor execution retain the original handlers.

use axum::{
    extract::{Request, State},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, factory_catalog_routes, local_auth_host, native_json, original};
const REGISTRY_SNAPSHOT: &str = include_str!("factory-mastra-api-providers.snapshot.json");

fn registry_value() -> Result<Value, serde_json::Error> {
    serde_json::from_str(REGISTRY_SNAPSHOT)
}

fn editor_error_key(path: &str) -> Option<&'static str> {
    let parts = path.split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        ["", "api", "processor-providers"] | ["", "api", "processor-providers", _] => {
            Some("processorProviders")
        }
        ["", "api", "tool-providers"]
        | ["", "api", "tool-providers", _, "toolkits"]
        | ["", "api", "tool-providers", _, "tools"]
        | ["", "api", "tool-providers", _, "tools", _, "schema"]
        | ["", "api", "tool-providers", _, "auth-status", _]
        | ["", "api", "tool-providers", _, "connections", _, "usage"] => Some("toolProviders"),
        _ => None,
    }
}

fn processor_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/processors/")
        .filter(|processor_id| !processor_id.is_empty() && !processor_id.contains('/'))
}
pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    let path = request.uri().path();
    let error_key = editor_error_key(path);
    let processor_id = processor_id(path);
    let supported_catalog = matches!(path, "/api/embedders" | "/api/processors");
    if request.method() != Method::GET
        || (!supported_catalog && error_key.is_none() && processor_id.is_none())
        || !local_auth_host(&request)
    {
        return original::proxy(State(original), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let parsed = registry_value().and_then(|snapshot| {
        if let Some(processor_id) = processor_id {
            let detail = snapshot
                .get("processorDetails")
                .and_then(|details| details.get(processor_id));
            return match detail {
                Some(detail) => Ok((StatusCode::OK, detail.clone())),
                None => Ok((
                    StatusCode::NOT_FOUND,
                    json!({"error": "Processor not found"}),
                )),
            };
        }
        let key = match error_key {
            Some(key) => key,
            None if path == "/api/embedders" => "embedders",
            None => "processors",
        };
        let status = if error_key.is_some() {
            StatusCode::INTERNAL_SERVER_ERROR
        } else {
            StatusCode::OK
        };
        snapshot
            .get(key)
            .cloned()
            .map(|body| (status, body))
            .ok_or_else(|| {
                serde_json::Error::io(std::io::Error::other("missing Mastra API registry entry"))
            })
    });
    match parsed {
        Ok((status, body)) => native_json(status, body, request.headers()),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Unable to load Mastra API registry"}),
            request.headers(),
        ),
    }
}
