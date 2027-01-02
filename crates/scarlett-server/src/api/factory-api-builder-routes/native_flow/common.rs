use super::*;
use axum::body::{Body, to_bytes};
use serde::de::DeserializeOwned;
use std::error::Error;
use tokio::sync::Semaphore;

pub(super) static SOURCE_SLOTS: Semaphore = Semaphore::const_new(2);
const MAX_BODY: usize = 1_048_576;

pub(super) fn source_scope(request: &Request, project: &str) -> Result<String, Response> {
    super::require_project_scope(request, project)?;
    let headers = request.headers();
    let auth = factory_request_auth::resolve_request_auth(request)
        .map_err(|_| failure(StatusCode::UNAUTHORIZED, "unauthorized", headers))?;
    if project.is_empty() || project.len() > 128 || project.contains('\0') {
        return Err(failure(StatusCode::BAD_REQUEST, "Invalid project", headers));
    }
    if request.uri().query().is_some() {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "Unexpected query",
            headers,
        ));
    }
    let mut types = headers.get_all(header::CONTENT_TYPE).iter();
    let content_type =
        match types.next() {
            Some(value) => Some(value.to_str().map_err(|_| {
                failure(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Expected JSON", headers)
            })?),
            None => None,
        };
    let valid = content_type
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !valid || types.next().is_some() {
        return Err(failure(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected JSON",
            headers,
        ));
    }
    Ok(auth.org_id)
}

pub(super) async fn source_body<T: DeserializeOwned>(body: Body) -> Result<T, StatusCode> {
    let bytes = to_bytes(body, MAX_BODY).await.map_err(|error| {
        if error
            .source()
            .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
        {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        }
    })?;
    serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)
}
