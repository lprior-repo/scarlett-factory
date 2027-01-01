use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use std::convert::Infallible;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::MethodRouter;
use axum::routing::future::RouteFuture;
use serde_json::json;
use tower::Service;

use super::operations::{Operation, Reach, Slice};

mod fb01;
mod fb02;
mod fb03;
mod fb04;
mod fb05;
mod fb06;
mod fb07;
mod fb08;
mod fb09;
mod fb10;
mod fb11;
mod fb12;
mod fb13;
mod fb14;
mod fb15;
mod fb16;
mod fb17;
mod ma01;
mod ma02;
mod ma03;
mod ma04;
mod ma05;
mod ma06;
mod ma07;
mod ma08;
mod ma09;
mod ma10;
mod ma11;
mod ma12;
mod ma13;
mod ma14;
mod ma15;
mod ma16;
mod ma17;
mod ma18;
mod ma19;
mod ma20;
mod ma21;
mod ma22;

pub(super) const SLICE_HEADER: &str = "x-scarlett-parity-slice";

static ROUTER: OnceLock<Mutex<Router>> = OnceLock::new();

fn mounted() -> &'static Mutex<Router> {
    ROUTER.get_or_init(|| {
        Mutex::new(
            Router::new()
                .merge(fb01::router())
                .merge(fb02::router())
                .merge(fb03::router())
                .merge(fb04::router())
                .merge(fb05::router())
                .merge(fb06::router())
                .merge(fb07::router())
                .merge(fb08::router())
                .merge(fb09::router())
                .merge(fb10::router())
                .merge(fb11::router())
                .merge(fb12::router())
                .merge(fb13::router())
                .merge(fb14::router())
                .merge(fb15::router())
                .merge(fb16::router())
                .merge(fb17::router())
                .merge(ma01::router())
                .merge(ma02::router())
                .merge(ma03::router())
                .merge(ma04::router())
                .merge(ma05::router())
                .merge(ma06::router())
                .merge(ma07::router())
                .merge(ma08::router())
                .merge(ma09::router())
                .merge(ma10::router())
                .merge(ma11::router())
                .merge(ma12::router())
                .merge(ma13::router())
                .merge(ma14::router())
                .merge(ma15::router())
                .merge(ma16::router())
                .merge(ma17::router())
                .merge(ma18::router())
                .merge(ma19::router())
                .merge(ma20::router())
                .merge(ma21::router())
                .merge(ma22::router()),
        )
    })
}

pub(super) struct Poisoned;

pub(super) fn warmup() {
    let _ = mounted();
}

pub(super) fn dispatch(request: Request) -> Result<RouteFuture<Infallible>, Poisoned> {
    match mounted().lock() {
        Ok(mut router) => Ok(router.call(request)),
        Err(_) => Err(Poisoned),
    }
}

fn with_slice_header(mut response: Response, operation: &Operation) -> Response {
    response.headers_mut().insert(
        header::HeaderName::from_static(SLICE_HEADER),
        header::HeaderValue::from_static(operation.slice.id()),
    );
    response
}

fn not_implemented(operation: &'static Operation, headers: &HeaderMap) -> Response {
    let mut response = crate::units::native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({
            "error": "native_route_unavailable",
            "code": "not_implemented",
            "upstream": operation.upstream.id(),
            "slice": operation.slice.id(),
            "operation": operation.name,
            "method": operation.verb.id(),
            "path": operation.path,
        }),
        headers,
    );
    response.headers_mut().insert(
        header::HeaderName::from_static(SLICE_HEADER),
        header::HeaderValue::from_static(operation.slice.id()),
    );
    response
}

fn unserved(
    operation: &'static Operation,
) -> impl Fn(HeaderMap) -> std::future::Ready<Response> + Clone {
    move |headers: HeaderMap| std::future::ready(not_implemented(operation, &headers))
}

pub(super) fn build(slice: Slice, served: Vec<(&'static str, MethodRouter)>) -> Router {
    let mut by_name: BTreeMap<&'static str, MethodRouter> = BTreeMap::new();
    for (name, methods) in served {
        assert!(
            Operation::of_slice(slice)
                .any(|operation| operation.name == name && operation.reach == Reach::Fresh),
            "served name {name} is not a fresh operation of slice {slice:?}"
        );
        by_name.insert(name, methods);
    }
    let mut by_path: BTreeMap<String, MethodRouter> = BTreeMap::new();
    for operation in Operation::of_slice(slice).filter(|operation| operation.reach == Reach::Fresh)
    {
        let entry = match by_name.remove(operation.name) {
            Some(entry) => entry,
            None => {
                let entry = match by_path.remove(&operation.axum_path()) {
                    Some(entry) => entry,
                    None => MethodRouter::new(),
                };
                match operation.verb.filter() {
                    Some(filter) => entry.on(filter, unserved(operation)),
                    None => entry.fallback(unserved(operation)),
                }
            }
        };
        by_path.insert(operation.axum_path(), entry);
    }
    assert!(by_name.is_empty(), "served entries for unknown operations");
    by_path
        .into_iter()
        .fold(Router::new(), |router, (path, methods)| {
            router.route(&path, methods)
        })
}
