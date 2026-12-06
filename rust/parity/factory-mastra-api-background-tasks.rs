//! Native empty-manager event stream for Scarlett's shipped Mastra configuration.
//!
//! `background-tasks-B9YLamYP.js:101-135` keeps an empty-manager ReadableStream
//! open without task frames; the deployed route also emits the LocalFactoryAuth
//! identity as its initial response bytes. The deployer adapter
//! (`@mastra/deployer/dist/server/index.js:3702-3753`) supplies the SSE headers
//! but does not add a periodic keepalive.
use std::convert::Infallible;

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use futures_util::{StreamExt, stream};
use tokio_util::bytes::Bytes;

pub(super) async fn handle(request: Request) -> Response {
    let first_frame = Ok::<Bytes, Infallible>(Bytes::from_static(
        br#"{"authenticated":true,"telemetryEnabled":false,"user":{"userId":"local","name":"Local user","organizationId":"local"},"provider":"local"}"#,
    ));
    let body = Body::from_stream(stream::iter([first_frame]).chain(stream::pending()));
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response.headers_mut().insert(
        header::TRANSFER_ENCODING,
        HeaderValue::from_static("chunked"),
    );
    super::factory_health::add_cors(request.headers(), response.headers_mut());
    response
}
