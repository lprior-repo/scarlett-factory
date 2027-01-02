//! Refuses input that no route can use, before it reaches a handler.

use axum::extract::Request;
use axum::http::{StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

const NUL_IN_TARGET: &str = "Request path and query must not contain NUL characters.";

/// PostgreSQL text cannot hold NUL, so an encoded NUL in an id or a filter
/// would otherwise surface as a database error and a 500.
pub(crate) async fn input_guard(request: Request, next: Next) -> Response {
    if !has_encoded_nul(request.uri()) {
        return next.run(request).await;
    }
    let mut response = (
        StatusCode::BAD_REQUEST,
        axum::Json(serde_json::json!({"error":"invalid_request","message":NUL_IN_TARGET})),
    )
        .into_response();
    crate::units::add_cors(request.headers(), response.headers_mut());
    response
}

fn has_encoded_nul(uri: &Uri) -> bool {
    uri.path().contains("%00") || uri.query().is_some_and(|query| query.contains("%00"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::{Router, middleware, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn refuses_an_encoded_nul_in_the_path_or_query() -> anyhow::Result<()> {
        let app = Router::new()
            .route("/items/{id}", get(|| async { "reached" }))
            .layer(middleware::from_fn(input_guard));
        for (target, expected) in [
            ("/items/plain", StatusCode::OK),
            ("/items/literal%2500", StatusCode::OK),
            ("/items/a%00b", StatusCode::BAD_REQUEST),
            ("/items/plain?q=%00", StatusCode::BAD_REQUEST),
        ] {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .uri(target)
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(response.status(), expected, "{target}");
        }
        Ok(())
    }
}
