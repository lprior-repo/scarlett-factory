use axum::extract::{FromRequest, Path, Query, Request, State};
use crate::request_view::RequestView;
use axum::response::{IntoResponse, Response, sse::Event};
use axum::routing::{get, post};
use axum::{Json, Router};

use super::super::AppState;
use super::service::{CreateSessionRequest, EventParams, ListParams, SubmitTurnRequest};
use super::{AccessKind, ApiError, SessionEvent, Ulid};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/runs/{id}/sessions",
            get(list_sessions).post(create_session),
        )
        .route(
            "/api/v1/sessions/{id}",
            get(get_session).fallback(session_method_not_found),
        )
        .route("/api/v1/sessions/{id}/events", get(list_events))
        .route("/api/v1/sessions/{id}/attach", get(attach))
        .route(
            "/api/v1/sessions/{id}/turns",
            post(submit).fallback(session_method_not_found),
        )
        .route(
            "/api/v1/sessions/{id}/turns/{turn_id}/interrupt",
            post(interrupt),
        )
        // Derived per-turn reads never existed: answer 404 rather than 405.
        .route(
            "/api/v1/sessions/{id}/turns/{turn_id}",
            get(session_method_not_found).fallback(session_method_not_found),
        )
}

/// Removed session routes answer a bare 404, as upstream does; no handler,
/// no store access, no project scope resolution.
async fn session_method_not_found() -> Response {
    axum::http::StatusCode::NOT_FOUND.into_response()
}

async fn scope(
    request: RequestView<'_>,
    state: &AppState,
    kind: AccessKind,
) -> Result<super::Scope, Response> {
    state
        .access
        .authorize(request, kind)
        .await
        .map_err(IntoResponse::into_response)
}

fn run_id(value: &str) -> Result<Ulid, Response> {
    value
        .parse()
        .map_err(|_| ApiError::bad_request("Invalid run ID.").into_response())
}

fn session_id(value: &str) -> Result<Ulid, Response> {
    value.parse().map_err(|error| {
        ApiError::bad_request(format!("Invalid session ID: {error}")).into_response()
    })
}

fn turn_id(value: &str) -> Result<Ulid, Response> {
    value
        .parse()
        .map_err(|error| ApiError::bad_request(format!("Invalid turn ID: {error}")).into_response())
}

async fn list_sessions(
    State(state): State<AppState>,
    Path(id): Path<String>,
    params: Result<Query<ListParams>, axum::extract::rejection::QueryRejection>,
    request: Request,
) -> Response {
    let params = match params {
        Ok(Query(params)) => params,
        Err(error) => return ApiError::bad_request(error.body_text()).into_response(),
    };
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let run_id = match run_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.service.list(&scope, &run_id, params).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn create_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let request = match Json::<CreateSessionRequest>::from_request(request, &state).await {
        Ok(Json(request)) => request,
        Err(error) => return ApiError::bad_request(error.body_text()).into_response(),
    };
    if request.title.as_ref().is_some_and(|title| title.len() > 4096)
        || request.model.as_ref().is_some_and(|model| model.len() > 512)
        || request.provider.as_ref().is_some_and(|provider| provider.len() > 512)
    {
        return ApiError::bad_request("Session field is too large.").into_response();
    }
    let run_id = match run_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.service.create(&scope, &run_id, request).await {
        Ok(session) => (axum::http::StatusCode::CREATED, Json(session)).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn get_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let session_id = match session_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.service.get(&scope, &session_id).await {
        Ok(session) => Json(session).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn list_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    params: Result<Query<EventParams>, axum::extract::rejection::QueryRejection>,
    request: Request,
) -> Response {
    let params = match params {
        Ok(Query(params)) => params,
        Err(error) => return ApiError::bad_request(error.body_text()).into_response(),
    };
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let session_id = match session_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.service.events(&scope, &session_id, params).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn attach(
    State(state): State<AppState>,
    Path(id): Path<String>,
    params: Result<Query<EventParams>, axum::extract::rejection::QueryRejection>,
    request: Request,
) -> Response {
    let params = match params {
        Ok(Query(params)) => params,
        Err(error) => return ApiError::bad_request(error.body_text()).into_response(),
    };
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let session_id = match session_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state
        .service
        .attach(scope, session_id, params.since_seq)
        .await
    {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn submit(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let request = match Json::<SubmitTurnRequest>::from_request(request, &state).await {
        Ok(Json(request)) => request,
        Err(error) => return ApiError::bad_request(error.body_text()).into_response(),
    };
    if request.input.len() > 262_144 {
        return ApiError::bad_request("Turn input is too large.").into_response();
    }
    let session_id = match session_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.service.submit(scope, session_id, request).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn interrupt(
    State(state): State<AppState>,
    Path((id, turn)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match scope(RequestView::from(&request), &state, AccessKind::User).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let session_id = match session_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let turn_id = match turn_id(&turn) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.service.interrupt(&scope, &session_id, &turn_id).await {
        Ok(event) => (axum::http::StatusCode::ACCEPTED, Json(event)).into_response(),
        Err(error) => error.into_response(),
    }
}

pub fn sse_event(event: &SessionEvent) -> Event {
    let data = serde_json::to_string(event).unwrap_or_else(|_| "null".to_owned());
    Event::default()
        .id(event.seq.to_string())
        .event(event.event.clone())
        .data(data)
}
