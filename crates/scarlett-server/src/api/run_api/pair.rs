use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;

use super::sessions::Ulid;
use super::{AccessKind, ApiError, AppState};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/runs/{id}/pair", get(status).post(unsupported))
        .route(
            "/api/v1/runs/{id}/pair/{pair_id}",
            get(unsupported_pair).delete(unsupported_pair),
        )
        .route(
            "/api/v1/runs/{id}/pair/{pair_id}/messages",
            post(unsupported_pair),
        )
        .route(
            "/api/v1/runs/{id}/pair/{pair_id}/transcript",
            get(unsupported_pair),
        )
}

async fn authorize(
    request: crate::request_view::RequestView<'_>,
    state: &AppState,
    id: &str,
) -> Result<Ulid, Response> {
    let run_id = id
        .parse()
        .map_err(|_| ApiError::bad_request("Invalid run ID."))
        .map_err(IntoResponse::into_response)?;
    state
        .access
        .authorize(request, AccessKind::RunManagement)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok(run_id)
}

async fn status(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match authorize(crate::request_view::RequestView::from(&request), &state, &id).await {
        Ok(run_id) => {
            Json(json!({ "run_id": run_id, "current_pair": null, "targets": [] })).into_response()
        }
        Err(response) => response,
    }
}

async fn unsupported_pair(
    State(state): State<AppState>,
    Path((id, _pair_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    unsupported_inner(&state, crate::request_view::RequestView::from(&request), &id).await
}

async fn unsupported(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    unsupported_inner(&state, crate::request_view::RequestView::from(&request), &id).await
}

async fn unsupported_inner(
    state: &AppState,
    request: crate::request_view::RequestView<'_>,
    id: &str,
) -> Response {
    match authorize(request, state, id).await {
        Ok(_) => ApiError::with_code(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "Pairing with a run's agent stage is not supported: the pair session ran through the legacy executor, which Petri replaced. Use an Ask Scarlett session on the run instead.",
            "pair_unsupported",
        ).into_response(),
        Err(response) => response,
    }
}
