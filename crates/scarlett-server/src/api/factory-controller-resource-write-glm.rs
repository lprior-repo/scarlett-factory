use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{ProjectReads, Registry, controller_not_found, native_json};
use crate::units::{
    factory_session_reads::{
        ProjectScope, guarded_session_resource_for_request, reaches_resource_for_request,
    },
    hono_decode_component,
};

pub(super) fn multipart_resource_target<'a>(
    headers: &HeaderMap,
    raw_body: &'a [u8],
) -> Option<&'a str> {
    let content_type = headers.get("content-type")?.to_str().ok()?;
    if !content_type
        .split(';')
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    let boundary = content_type
        .split(';')
        .find_map(|parameter| {
            let (name, value) = parameter.trim().split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("boundary")
                .then_some(value.trim().trim_matches('"'))
        })
        .filter(|boundary| !boundary.is_empty())?;
    let delimiter = format!("--{boundary}");
    std::str::from_utf8(raw_body)
        .ok()?
        .split(&delimiter)
        .find_map(|part| {
            let (part_headers, value) = part.split_once("\r\n\r\n")?;
            let target_field = part_headers.split("\r\n").any(|header| {
                header
                    .split(';')
                    .any(|parameter| parameter.trim() == "name=\"newResourceId\"")
            });
            if !target_field || part_headers.contains("filename=") {
                return None;
            }
            value.strip_suffix("\r\n").filter(|value| !value.is_empty())
        })
}

pub(super) async fn set_resource(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    body: Option<&Value>,
    multipart_target: Option<&str>,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let session_id = hono_decode_component(session_id);
    let _transition = registry.transition_guard(&session_id).await;
    let body_resource = body
        .and_then(Value::as_object)
        .and_then(|body| body.get("newResourceId"))
        .and_then(Value::as_str);
    let live_resource = registry.resource_for(&session_id).await;
    match guarded_session_resource_for_request(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
        scope,
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => {}
        Ok(_) => return session_not_found(headers),
        Err(error) => return storage_error(error, headers),
    }
    if let Some(target) = body_resource
        .or(multipart_target)
        .filter(|resource| !resource.is_empty())
    {
        match reaches_resource_for_request(&storage.pool, target, storage.integrations, scope).await
        {
            Ok(true) => {}
            Ok(false) => return session_not_found(headers),
            Err(error) => return storage_error(error, headers),
        }
    }
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let body = body.filter(|_| super::json_request(headers));
    if let Some(issues) =
        super::validation_failure(super::BodyContract::Required(&["newResourceId"]), body)
    {
        return super::invalid_body_response(issues, headers);
    }
    let Some(new_resource) = body_resource else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]}),
            headers,
        );
    };
    if new_resource.is_empty() {
        return super::invalid_body_response(
            vec![
                json!({"field":"newResourceId","message":"Too small: expected string to have >=1 characters"}),
            ],
            headers,
        );
    }
    if registry
        .set_resource(&session_id, new_resource.to_owned())
        .await
    {
        return native_json(StatusCode::OK, json!({"ok":true}), headers);
    }
    session_not_found(headers)
}

fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller resource update failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::multipart_resource_target;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn multipart_target_reads_text_field() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_static("multipart/form-data; boundary=ResourceBoundary"),
        );
        let body = b"--ResourceBoundary\r\nContent-Disposition: form-data; name=\"newResourceId\"\r\n\r\nforeign-to-resource-write-owner\r\n--ResourceBoundary--\r\n";

        assert_eq!(
            multipart_resource_target(&headers, body),
            Some("foreign-to-resource-write-owner")
        );
    }

    #[test]
    fn multipart_target_ignores_file_fields() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_static("multipart/form-data; boundary=ResourceBoundary"),
        );
        let body = b"--ResourceBoundary\r\nContent-Disposition: form-data; name=\"newResourceId\"; filename=\"payload\"\r\nContent-Type: text/plain\r\n\r\nforeign-to-resource-write-owner\r\n--ResourceBoundary--\r\n";

        assert_eq!(multipart_resource_target(&headers, body), None);
    }
}
