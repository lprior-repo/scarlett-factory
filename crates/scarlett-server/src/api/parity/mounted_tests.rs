use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::Value;
use tokio::time::timeout;
use tower::ServiceExt as _;

use super::operations::{Operation, Reach, Verb};
use crate::units::observability_traces::delta_tests::{fixture, router_for};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SLICE_HEADER: &str = "x-scarlett-parity-slice";

const PUBLIC: [(&str, &str); 8] = [
    ("GET", "/api/auth/capabilities"),
    ("GET", "/api/auth/me"),
    ("GET", "/api/auth/sso/login"),
    ("GET", "/api/auth/sso/callback"),
    ("POST", "/api/auth/logout"),
    ("POST", "/api/auth/refresh"),
    ("POST", "/api/auth/credentials/sign-in"),
    ("POST", "/api/auth/credentials/sign-up"),
];

fn concrete(template: &str) -> String {
    template
        .split('/')
        .map(|segment| {
            if segment.starts_with(':') || (segment.starts_with('{') && segment.ends_with('}')) {
                "example"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn method_of(operation: &Operation) -> Method {
    match operation.verb {
        Verb::Get | Verb::Any => Method::GET,
        Verb::Post => Method::POST,
        Verb::Put => Method::PUT,
        Verb::Patch => Method::PATCH,
        Verb::Delete => Method::DELETE,
    }
}

async fn call(
    router: &mut Router,
    method: &Method,
    path: &str,
    host: &str,
    origin: bool,
) -> TestResult<(StatusCode, HeaderMap, Body)> {
    let mut builder = Request::builder()
        .method(method.as_str())
        .uri(path)
        .header(header::HOST, host);
    if origin {
        builder = builder.header(header::ORIGIN, format!("http://{host}"));
    }
    let request = builder.body(Body::empty())?;
    let response = timeout(Duration::from_secs(30), router.oneshot(request))
        .await
        .map_err(|error| format!("{path}: timed out: {error}"))??;
    let (parts, body) = response.into_parts();
    Ok((parts.status, parts.headers, body))
}

async fn body_json(body: Body) -> TestResult<Value> {
    let bytes = to_bytes(body, 1024 * 1024).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn every_fresh_row_reaches_its_slice_router_or_an_existing_handler() -> TestResult {
    let fx = fixture().await?;
    let mut router = router_for(&fx).await?;
    let mut sliced = 0_usize;
    let mut existing = 0_usize;
    for operation in Operation::all().filter(|operation| operation.reach == Reach::Fresh) {
        let method = method_of(operation);
        let path = concrete(operation.path);
        let label = format!("{} {} {}", operation.slice.id(), method, path);
        let (status, headers, body) = call(&mut router, &method, &path, "localhost", true).await?;
        match headers.get(SLICE_HEADER) {
            Some(slice) => {
                assert_eq!(slice.to_str()?, operation.slice.id(), "{label}");
                assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{label}");
                let body = body_json(body).await?;
                assert_eq!(body["operation"], operation.name, "{label}");
                assert_eq!(body["slice"], operation.slice.id(), "{label}");
                assert_eq!(body["upstream"], operation.upstream.id(), "{label}");
                assert_eq!(body["code"], "not_implemented", "{label}");
                sliced += 1;
            }
            None => {
                assert!(
                    crate::units::factory_route_registry::is_registered(&method, &path),
                    "{label}: {status} answered by neither a slice router nor a registered handler"
                );
                let is_bare_not_found = status == StatusCode::NOT_FOUND
                    && headers
                        .get(header::CONTENT_TYPE)
                        .is_some_and(|value| value.as_bytes().starts_with(b"text/plain"));
                assert!(!is_bare_not_found, "{label}: unrouted 404");
                existing += 1;
            }
        }
    }
    assert!(
        sliced > 0 && existing > 0,
        "sliced {sliced}, existing {existing}"
    );
    Ok(())
}

#[tokio::test]
async fn slice_handler_with_path_string_reaches_its_handler() -> TestResult {
    use super::operations::Slice;
    use super::slices::build;
    use axum::extract::Path;
    use axum::response::IntoResponse;
    use axum::routing::get;
    let operation = Operation::of_slice(Slice::Fb04)
        .find(|operation| operation.reach == Reach::Fresh && operation.axum_path().contains("{id}"))
        .ok_or("no fresh Fb04 operation")?;
    let mut router = build(
        Slice::Fb04,
        vec![(
            operation.name,
            get(|Path(id): Path<String>| async move { (StatusCode::OK, id).into_response() }),
        )],
    );
    let (status, headers, body) = call(
        &mut router,
        &method_of(operation),
        &concrete(operation.path),
        "localhost",
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = headers;
    let bytes = to_bytes(body, 1024).await?;
    assert_eq!(String::from_utf8(bytes.to_vec())?, "example");
    Ok(())
}

#[tokio::test]
async fn retired_rows_stay_unmounted() -> TestResult {
    let fx = fixture().await?;
    let mut router = router_for(&fx).await?;
    let mut checked = 0_usize;
    for operation in Operation::all().filter(|operation| operation.reach == Reach::Retired) {
        let method = method_of(operation);
        let path = concrete(operation.path);
        let (status, headers, _) = call(&mut router, &method, &path, "localhost", true).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        assert!(headers.get(SLICE_HEADER).is_none(), "{method} {path}");
        checked += 1;
    }
    assert!(checked > 0);
    Ok(())
}

#[tokio::test]
async fn unauthenticated_non_loopback_requests_are_refused_for_every_fresh_row() -> TestResult {
    let fx = fixture().await?;
    let mut router = router_for(&fx).await?;
    for operation in Operation::all().filter(|operation| operation.reach == Reach::Fresh) {
        let method = method_of(operation);
        let path = concrete(operation.path);
        if PUBLIC.iter().any(|(public_method, public_path)| {
            *public_method == method.as_str() && *public_path == path
        }) {
            continue;
        }
        let label = format!("{} {} {}", operation.slice.id(), method, path);
        let (status, headers, body) =
            call(&mut router, &method, &path, "example.com", false).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{label}");
        assert!(headers.get(SLICE_HEADER).is_none(), "{label}");
        assert_eq!(body_json(body).await?["error"], "unauthorized", "{label}");
    }
    Ok(())
}

#[tokio::test]
async fn unknown_v1_paths_keep_the_catch_all_behaviour() -> TestResult {
    let fx = fixture().await?;
    let mut router = router_for(&fx).await?;
    let (status, headers, _) = call(
        &mut router,
        &Method::GET,
        "/api/v1/not-an-operation",
        "localhost",
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(headers.get(SLICE_HEADER).is_none());
    for operation in Operation::all().filter(|operation| operation.reach == Reach::Existing) {
        let (_, headers, _) = call(
            &mut router,
            &method_of(operation),
            &concrete(operation.path),
            "localhost",
            true,
        )
        .await?;
        assert!(headers.get(SLICE_HEADER).is_none(), "{}", operation.name);
    }
    let (status, _, body) = call(
        &mut router,
        &Method::GET,
        "/api/v1/not-an-operation",
        "example.com",
        false,
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body_json(body).await?["error"], "unauthorized");
    Ok(())
}
