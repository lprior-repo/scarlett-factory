use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

use super::Original;

pub(super) async fn handle(State(_original): State<Original>, _request: Request) -> Response {
    not_found()
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "404 Not Found").into_response()
}
