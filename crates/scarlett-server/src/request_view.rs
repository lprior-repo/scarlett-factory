use axum::extract::Request;
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, Method, Uri};

#[derive(Clone, Copy)]
pub struct RequestView<'a> {
    pub headers: &'a HeaderMap,
    pub uri: &'a Uri,
    pub extensions: &'a Extensions,
    pub method: &'a Method,
}

impl<'a> From<&'a Request> for RequestView<'a> {
    fn from(request: &'a Request) -> Self {
        Self {
            headers: request.headers(),
            uri: request.uri(),
            extensions: request.extensions(),
            method: request.method(),
        }
    }
}

impl<'a> From<&'a Parts> for RequestView<'a> {
    fn from(parts: &'a Parts) -> Self {
        Self {
            headers: &parts.headers,
            uri: &parts.uri,
            extensions: &parts.extensions,
            method: &parts.method,
        }
    }
}
