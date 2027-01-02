use axum::{http::{HeaderMap, StatusCode}, response::Response};
use serde_json::{Value, json};

use super::{ProjectReads, StoredScope, native_json};

pub(super) async fn execute(
    storage: &ProjectReads,
    scope: Option<&StoredScope>,
    headers: &HeaderMap,
    data: &Value,
    graph: bool,
) -> Response {
    let Some(scope) = scope else {
        return native_json(StatusCode::FORBIDDEN, json!({"error":"project scope required"}), headers);
    };
    let Some(store) = storage.vector_store.as_ref() else {
        return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"vector store unavailable"}), headers);
    };
    if !data.is_object() || (graph && !data.get("graph").is_some_and(Value::is_object)) {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":"invalid retrieval input"}), headers);
    }
    let store = match store.project(scope.project_id()) {
        Ok(store) => store,
        Err(error) => return error_response(error, headers),
    };
    match store.query_scoped(data, scope, &Default::default()).await {
        Ok(body) => crate::units::native_raw_json(StatusCode::OK, body, headers),
        Err(error) => error_response(error, headers),
    }
}

fn error_response(error: crate::units::vector_pg::VectorPgError, headers: &HeaderMap) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    native_json(status, json!({"error":error.message}), headers)
}
