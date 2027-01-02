use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use scarlett_runtime::api_runs::{self, pairing};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{AccessKind, ApiError, AppState};
use crate::request_view::RequestView;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/runs/{id}/pair", get(status).post(start))
        .route("/api/v1/runs/{id}/pair/{pair_id}", get(get_pair).delete(end))
        .route("/api/v1/runs/{id}/pair/{pair_id}/messages", post(send))
        .route("/api/v1/runs/{id}/pair/{pair_id}/transcript", get(transcript))
}

struct Context {
    scope: api_runs::Scope,
    user: String,
    run: Uuid,
    pool: sqlx::PgPool,
}

async fn context(state: &AppState, request: RequestView<'_>, id: &str) -> Result<Context, ApiError> {
    let id = id.parse::<ulid::Ulid>().map_err(|_| ApiError::bad_request("Invalid run ID."))?;
    let scope = state.access.authorize(request, AccessKind::RunManagement).await?;
    let runtime_scope = api_runs::Scope::new(scope.org_id.to_string(), scope.project_id.to_string()).map_err(|_| ApiError::not_found("Run not found."))?;
    let pool = state.pair_pool.clone().ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Pair storage unavailable."))?;
    Ok(Context { scope:runtime_scope, user:scope.user_id.to_string(), run:api_runs::ulid_to_uuid(id), pool })
}

fn pair_id(id: &str) -> Result<Uuid, ApiError> {
    id.parse::<ulid::Ulid>().map(api_runs::ulid_to_uuid).map_err(|_| ApiError::not_found("Pair not found."))
}
fn pair_error(error: api_runs::control::ControlError) -> ApiError {
    use api_runs::control::ControlError;
    match error {
        ControlError::NotFound => ApiError::not_found("Run or pair not found."),
        ControlError::Invalid { detail } => ApiError::bad_request(detail),
        ControlError::Conflict { detail, code } => match code {
            Some(code) => ApiError::with_code(StatusCode::CONFLICT, detail, code),
            None => ApiError::new(StatusCode::CONFLICT, detail),
        },
        ControlError::Unavailable { detail, .. } => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, detail),
        _ => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Pair storage operation failed."),
    }
}
fn response(result: Result<Value, ApiError>, status: StatusCode) -> Response {
    match result { Ok(value) => (status, Json(value)).into_response(), Err(error) => error.into_response() }
}
async fn parse<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, 128 * 1024).await.map_err(|_| ApiError::bad_request("Invalid request body."))?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError::bad_request("Invalid request body."))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start { stage_id: String }
#[derive(Deserialize)]
struct Message { text: String, client_message_id: Option<String> }

async fn status(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    let result = async {
        let (parts, _) = request.into_parts();
        let ctx = context(&state, (&parts).into(), &id).await?;
        let targets = pairing::targets(&ctx.pool, &ctx.scope, ctx.run).await.map_err(pair_error)?;
        let current = pairing::get(&ctx.pool, &ctx.scope, ctx.run, None).await.map_err(pair_error)?;
        Ok(json!({"run_id":id,"current_pair":current,"targets":pairing::target_values(&targets)}))
    }.await;
    response(result, StatusCode::OK)
}
async fn start(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    let result = async {
        let (parts, body) = request.into_parts();
        let ctx = context(&state, (&parts).into(), &id).await?;
        let body: Start = parse(body).await?;
        if body.stage_id.is_empty() || body.stage_id.len() > 256 || body.stage_id.chars().any(char::is_control) {
            return Err(ApiError::bad_request("Invalid stage ID."));
        }
        pairing::start(&ctx.pool, &ctx.scope, ctx.run, &body.stage_id).await.map_err(pair_error)
    }.await;
    response(result, StatusCode::OK)
}
async fn get_pair(State(state): State<AppState>, Path((id, pair)): Path<(String,String)>, request: Request) -> Response {
    let result = async {
        let (parts, _) = request.into_parts();
        let ctx = context(&state, (&parts).into(), &id).await?;
        pairing::get(&ctx.pool, &ctx.scope, ctx.run, Some(pair_id(&pair)?)).await.map_err(pair_error)?.ok_or_else(|| ApiError::not_found("Run or pair not found."))
    }.await;
    response(result, StatusCode::OK)
}
async fn end(State(state): State<AppState>, Path((id, pair)): Path<(String,String)>, request: Request) -> Response {
    let result = async {
        let (parts, _) = request.into_parts();
        let ctx = context(&state, (&parts).into(), &id).await?;
        pairing::end(&ctx.pool, &ctx.scope, ctx.run, pair_id(&pair)?).await.map_err(pair_error)
    }.await;
    response(result, StatusCode::OK)
}
async fn send(State(state): State<AppState>, Path((id, pair)): Path<(String,String)>, request: Request) -> Response {
    let result = async {
        let (parts, body) = request.into_parts();
        let ctx = context(&state, (&parts).into(), &id).await?;
        let pair = pair_id(&pair)?;
        let body: Message = parse(body).await?;
        pairing::send(&ctx.pool, &ctx.scope, ctx.run, pair, &body.text, body.client_message_id.as_deref(), &ctx.user).await.map_err(pair_error)
    }.await;
    response(result, StatusCode::ACCEPTED)
}
async fn transcript(State(state): State<AppState>, Path((id, pair)): Path<(String,String)>, request: Request) -> Response {
    let result = async {
        let (parts, _) = request.into_parts();
        let ctx = context(&state, (&parts).into(), &id).await?;
        let mut since = 1i64;
        let mut limit = 100i64;
        for (key, value) in url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()) {
            match key.as_ref() {
                "since_seq" => since = value.parse().map_err(|_| ApiError::bad_request("Invalid since_seq."))?,
                "limit" => limit = value.parse().map_err(|_| ApiError::bad_request("Invalid limit."))?,
                _ => return Err(ApiError::bad_request("Invalid query parameter.")),
            }
        }
        if since < 1 || !(1..=1000).contains(&limit) { return Err(ApiError::bad_request("Invalid transcript pagination.")); }
        pairing::transcript(&ctx.pool, &ctx.scope, ctx.run, pair_id(&pair)?, since, limit).await.map_err(pair_error)
    }.await;
    response(result, StatusCode::OK)
}
