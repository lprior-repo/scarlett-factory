//! Adapter from the wired HTTP routes to the native health library.

use std::collections::HashMap;
use std::future::{Ready, ready};

use axum::extract::Request;
use axum::http::Method;
use axum::response::Response;

pub(super) fn handle(_: &str, _: HashMap<String, String>, request: Request) -> Ready<Response> {
    let response = if request.method() == Method::OPTIONS {
        scarlett_health_rs::options(request.headers())
    } else {
        scarlett_health_rs::get(request.headers())
    };
    ready(response)
}
