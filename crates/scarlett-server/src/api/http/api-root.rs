use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

const PAGE: &str = include_str!("../../../assets/factory-api-root-template.html");
const PAGE_POLICY: &str = "default-src 'none'; \
     style-src 'unsafe-inline' https://cdnjs.cloudflare.com/ajax/libs/inter-ui/; \
     font-src https://cdnjs.cloudflare.com/ajax/libs/inter-ui/; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

pub(super) async fn handle(method: Method) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=UTF-8"),
            (header::CONTENT_SECURITY_POLICY, PAGE_POLICY),
        ],
        PAGE,
    )
        .into_response()
}
