use axum::extract::Request;
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, Uri};

#[derive(Clone, Copy)]
pub struct RequestView<'a> {
    pub headers: &'a HeaderMap,
    pub uri: &'a Uri,
    pub extensions: &'a Extensions,
}

impl<'a> From<&'a Request> for RequestView<'a> {
    fn from(request: &'a Request) -> Self {
        Self {
            headers: request.headers(),
            uri: request.uri(),
            extensions: request.extensions(),
        }
    }
}

impl<'a> From<&'a Parts> for RequestView<'a> {
    fn from(parts: &'a Parts) -> Self {
        Self {
            headers: &parts.headers,
            uri: &parts.uri,
            extensions: &parts.extensions,
        }
    }
}
