//! Local-profile POST `/web/telemetry/activity` behavior from the pinned Factory route.
//!
//! Hosted telemetry is deliberately delegated: its only effect is an external `PostHog` event.

use std::convert::Infallible;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::uri::Authority;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use serde_json::{Value, json};

use crate::original::{self, Original};
use crate::units::{ProjectReads, add_cors};

const BODY_LIMIT: usize = 512;
const ALLOW_HEADERS: HeaderValue = HeaderValue::from_static(
    "Content-Type,Authorization,A2A-Version,x-mastra-client-type,x-mastra-dev-playground,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
);
const ALLOW_METHODS: HeaderValue = HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS");
const MAX_AGE: HeaderValue = HeaderValue::from_static("3600");
const EXPOSED_VARY: HeaderValue =
    HeaderValue::from_static("Origin, Access-Control-Request-Headers");
const LOCAL_PUBLIC_ORIGIN: &str = "http://localhost:4111";

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !local_telemetry_profile(&storage) {
        return original::proxy(State(original), request).await;
    }
    if request.method() == Method::OPTIONS {
        return preflight(request.headers());
    }
    if !local_loopback_host(&request) {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", request.headers());
    }
    if matches!(request.method(), &Method::GET | &Method::HEAD) {
        return super::factory_route_registry::fallback(State(original), request).await;
    }
    if request.method() != Method::POST {
        return not_found(request.headers());
    }
    if !local_loopback_origin(&request) {
        return json_error(StatusCode::UNAUTHORIZED, "unauthorized", request.headers());
    }
    post_activity(request).await
}

fn local_telemetry_profile(storage: &ProjectReads) -> bool {
    storage.local_factory_settings && storage.native_features
}

async fn post_activity(request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "", headers);
    };
    if let Some(origin) = request_origin(headers)
        && !allowed_origin(origin)
    {
        return empty(StatusCode::FORBIDDEN, headers);
    }
    if !json_content_type(headers) {
        return empty(StatusCode::UNSUPPORTED_MEDIA_TYPE, headers);
    }
    if !valid_activity(&bytes) {
        return empty(StatusCode::BAD_REQUEST, headers);
    }
    empty(StatusCode::NO_CONTENT, headers)
}

fn valid_activity(body: &[u8]) -> bool {
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let Some(Value::String(activity)) = object.get("activity") else {
        return false;
    };
    let Some(Value::String(page)) = object.get("page") else {
        return false;
    };
    object.len() == 2
        && matches!(activity.as_str(), "page_view" | "interaction")
        && matches!(
            page.as_str(),
            "onboarding"
                | "work"
                | "review"
                | "overview"
                | "attention"
                | "activity"
                | "rules"
                | "audit"
                | "knowledge"
                | "settings"
                | "slack_connection"
                | "workspace"
                | "thread"
                | "new_session"
                | "new_factory"
        )
}

fn json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
        })
}

fn local_loopback_host(request: &Request) -> bool {
    if request.uri().authority().is_some() {
        return false;
    }
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let Some(host) = hosts
        .next()
        .and_then(|value| Authority::try_from(value.as_bytes()).ok())
    else {
        return false;
    };
    hosts.next().is_none() && crate::loopback(host.host())
}

fn local_loopback_origin(request: &Request) -> bool {
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return true;
    };
    origins.next().is_none()
        && origin
            .to_str()
            .ok()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .and_then(|url| url.host_str().map(str::to_owned))
            .is_some_and(|host| crate::loopback(&host))
}

fn request_origin(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::ORIGIN)
        .and_then(|origin| origin.to_str().ok())
}

fn allowed_origin(origin: &str) -> bool {
    let public_origin = crate::launch_environment::var("MASTRACODE_PUBLIC_URL").map_or_else(
        || LOCAL_PUBLIC_ORIGIN.to_owned(),
        |value| value.trim_end_matches('/').to_owned(),
    );
    origin == public_origin
}

fn empty(status: StatusCode, headers: &HeaderMap) -> Response {
    let mut response = if status == StatusCode::NO_CONTENT {
        status.into_response()
    } else {
        let body = Body::from_stream(stream::empty::<Result<Bytes, Infallible>>());
        (status, body).into_response()
    };
    add_cors(headers, response.headers_mut());
    response
}

fn json_error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    let mut response = (status, axum::Json(json!({"error": message}))).into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn not_found(headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn preflight(headers: &HeaderMap) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let response_headers = response.headers_mut();
    add_cors(headers, response_headers);
    response_headers.insert(header::VARY, EXPOSED_VARY);
    response_headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, ALLOW_HEADERS);
    response_headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, ALLOW_METHODS);
    response_headers.insert(header::ACCESS_CONTROL_MAX_AGE, MAX_AGE);
    response
}
