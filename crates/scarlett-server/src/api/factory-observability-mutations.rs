use axum::{
    body::to_bytes,
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::json;
use sqlx::PgPool;

use super::super::{
    factory_request_auth::resolve_request_auth,
    factory_scarlett_api_gate::DEFAULT_BODY_LIMIT,
    factory_scarlett_eval_scope::EvalScope,
    factory_stored_judge_runtime::StoredJudgeConfig,
    hono_decode_component, native_json, observability_scope,
    observability_signal_delete::{self, Kind},
    observability_signal_write, observability_trace_delete, observability_trace_score,
};
use super::{QUERY_BODY_LIMIT, local_enabled, media};

pub(super) enum Mutation<'a> {
    Delete(Kind),
    Create(Kind),
    ReplaceFeedback(&'a str),
    DeleteTraces,
    ScoreTraces,
}

impl<'a> Mutation<'a> {
    pub(super) fn route(method: &Method, path: &'a str) -> Option<Self> {
        match (method, path) {
            (&Method::POST, "/api/observability/traces/delete") => Some(Self::DeleteTraces),
            (&Method::POST, "/api/observability/traces/score") => Some(Self::ScoreTraces),
            (&Method::POST, "/api/observability/scores") => Some(Self::Create(Kind::Score)),
            (&Method::POST, "/api/observability/feedback") => Some(Self::Create(Kind::Feedback)),
            (&Method::DELETE, "/api/observability/scores") => Some(Self::Delete(Kind::Score)),
            (&Method::DELETE, "/api/observability/feedback") => Some(Self::Delete(Kind::Feedback)),
            (&Method::PUT, path) => path
                .strip_prefix("/api/observability/feedback/")
                .filter(|id| !id.is_empty() && !id.contains('/'))
                .map(Self::ReplaceFeedback),
            _ => None,
        }
    }

    pub(super) async fn execute(self, pool: &PgPool, request: Request) -> Response {
        let local = local_enabled(&request);
        let evaluation = matches!(self, Self::DeleteTraces | Self::ScoreTraces);
        let auth = resolve_request_auth(&request);
        let scope = if evaluation {
            None
        } else {
            match observability_scope::resolve(pool, &request).await {
                Ok(scope) => local.then_some(scope),
                Err((status, error)) => return native_json(status, error, request.headers()),
            }
        };
        let limit = match self {
            Self::DeleteTraces => QUERY_BODY_LIMIT,
            Self::ScoreTraces => observability_trace_score::BODY_LIMIT,
            _ => DEFAULT_BODY_LIMIT,
        };
        let (parts, body) = request.into_parts();
        let headers = &parts.headers;
        let Ok(bytes) = to_bytes(body, limit).await else {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                headers,
            );
        };
        let parsed = match media::parse(headers, bytes).await {
            Ok(parsed) => parsed,
            Err(error) => return media::bad_request(headers, error),
        };
        let (result, failure) = match self {
            Self::Delete(kind) => (
                observability_signal_delete::handle(pool, parsed, scope.as_ref(), kind).await,
                "Error deleting signals",
            ),
            Self::Create(kind) => (
                observability_signal_write::handle(pool, parsed, scope.as_ref(), kind, None).await,
                "Error saving signal",
            ),
            Self::ReplaceFeedback(raw) => {
                let id = hono_decode_component(raw);
                (
                    observability_signal_write::handle(
                        pool,
                        parsed,
                        scope.as_ref(),
                        Kind::Feedback,
                        Some(&id),
                    )
                    .await,
                    "Error replacing feedback",
                )
            }
            Self::DeleteTraces => {
                let auth = match auth.clone() {
                    Ok(auth) => auth,
                    Err(_) => {
                        return native_json(
                            StatusCode::UNAUTHORIZED,
                            json!({"error":"unauthorized"}),
                            headers,
                        );
                    }
                };
                let scope = match EvalScope::resolve_owned(pool, auth, headers.clone()).await {
                    Ok(scope) => scope,
                    Err(response) => return response,
                };
                (
                    observability_trace_delete::handle(pool, &scope, parsed, local).await,
                    "Error deleting traces",
                )
            }
            Self::ScoreTraces => {
                let auth = match auth.clone() {
                    Ok(auth) => auth,
                    Err(_) => {
                        return native_json(
                            StatusCode::UNAUTHORIZED,
                            json!({"error":"unauthorized"}),
                            headers,
                        );
                    }
                };
                let scope = match EvalScope::resolve_owned(pool, auth, headers.clone()).await {
                    Ok(scope) => scope,
                    Err(response) => return response,
                };
                let config = parts
                    .extensions
                    .get::<StoredJudgeConfig>()
                    .cloned()
                    .unwrap_or_default();
                (
                    observability_trace_score::handle(pool, parsed, local, &scope, &config).await,
                    "Error scoring traces",
                )
            }
        };
        match result {
            Ok((status, payload)) => native_json(status, payload, headers),
            Err(error) => {
                tracing::warn!(%error, "{failure}");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":failure}),
                    headers,
                )
            }
        }
    }
}
