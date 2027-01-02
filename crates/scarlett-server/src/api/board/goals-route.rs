use std::path::{Path as FilePath, PathBuf};

use axum::Extension;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{Local, NaiveDate, Utc};
use scarlett_core::goals::GoalsReport;
use scarlett_runtime::daily::{self, DailyError};
use scarlett_runtime::goals::{GOALS_FILE_ENV, report};
use serde::Deserialize;
use serde_json::json;

use super::{ProjectReads, native_json};

#[path = "goals-route/roadmap.rs"]
pub(super) mod roadmap;

#[path = "goals-route/assessment.rs"]
pub(super) mod assessment;

#[path = "goals-route/outcome_samples.rs"]
pub(super) mod outcome_samples;

#[path = "goals-route/improvement.rs"]
pub(super) mod improvement;

#[path = "goals-route/bets.rs"]
pub(super) mod bets;

#[path = "goals-route/review-decisions.rs"]
pub(super) mod review_decisions;

#[derive(Deserialize)]
pub(super) struct EventQuery {
    after: Option<i64>,
}

pub(super) async fn events(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<EventQuery>, QueryRejection>,
    request: Request,
) -> Response {
    const UNAVAILABLE: &str = "events_unavailable";
    let headers = request.headers();
    let auth = match super::request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => return native_json(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}), headers),
    };
    let Ok(Query(query)) = query else {
        return native_json(StatusCode::BAD_REQUEST, json!({"error": "invalid_cursor"}), headers);
    };
    let after = query.after.unwrap_or(0);
    if after < 0 {
        return native_json(StatusCode::BAD_REQUEST, json!({"error": "invalid_cursor"}), headers);
    }
    let Some(id) = path.ok().and_then(|Path(id)| uuid::Uuid::parse_str(&id).ok()) else {
        return missing(headers);
    };
    if request.extensions().get::<super::contract::principal::ApiPrincipal>()
        .is_some_and(|principal| !principal.allows_project(id)) {
        return missing(headers);
    }
    let known = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2)",
    ).bind(&auth.org_id).bind(id).fetch_one(&storage.pool).await;
    match known {
        Ok(true) => {},
        Ok(false) => return missing(headers),
        Err(error) => return unavailable(UNAVAILABLE, &id.to_string(), &error, headers),
    }
    let id = id.to_string();
    match scarlett_runtime::events::projection::list(&storage.pool, &auth.org_id, &id, after).await {
        Ok(events) => native_json(StatusCode::OK, json!({"events": events}), headers),
        Err(error) => unavailable(UNAVAILABLE, &id, &error, headers),
    }
}

#[derive(Deserialize)]
pub(super) struct DailyQuery {
    date: Option<NaiveDate>,
}

fn goals_file() -> Option<PathBuf> {
    std::env::var_os(GOALS_FILE_ENV).map(PathBuf::from)
}

fn unavailable(
    code: &'static str,
    project: &str,
    error: &(dyn std::error::Error + 'static),
    headers: &HeaderMap,
) -> Response {
    tracing::warn!(project, reason = ?error, "{code}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": code, "message": error.to_string() }),
        headers,
    )
}

/// The project's id, or the response for a project this server does not have.
async fn known_project(
    storage: &ProjectReads,
    path: Result<Path<String>, PathRejection>,
    code: &'static str,
    headers: &HeaderMap,
) -> Result<String, Response> {
    let id = path.map(|Path(id)| id.to_ascii_lowercase());
    let Some(id) = id.ok().filter(|id| super::projects::is_uuid(id)) else {
        return Err(missing(headers));
    };
    let known = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = 'local' AND id = $1::uuid)",
    )
    .bind(&id)
    .fetch_one(&storage.pool)
    .await;
    match known {
        Ok(true) => Ok(id),
        Ok(false) => Err(missing(headers)),
        Err(error) => Err(unavailable(code, &id, &error, headers)),
    }
}

fn missing(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({ "error": "Project not found" }),
        headers,
    )
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    const UNAVAILABLE: &str = "goals_unavailable";
    let headers = request.headers();
    let id = match known_project(&storage, path, UNAVAILABLE, headers).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let goals = match goals_file() {
        Some(file) => report(&storage.pool, &file, "local", &id).await,
        None => Ok(GoalsReport::default()),
    };
    match goals {
        Ok(goals) => native_json(StatusCode::OK, json!(goals), headers),
        Err(error) => unavailable(UNAVAILABLE, &id, &error, headers),
    }
}

pub(super) async fn daily(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<DailyQuery>, QueryRejection>,
    request: Request,
) -> Response {
    const UNAVAILABLE: &str = "daily_report_unavailable";
    let headers = request.headers();
    let refused = |message: String| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_date", "message": message }),
            headers,
        )
    };
    let Ok(Query(DailyQuery { date })) = query else {
        return refused("date must be a day such as 2026-12-23".to_owned());
    };
    let id = match known_project(&storage, path, UNAVAILABLE, headers).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let file = goals_file();
    let file = file.as_deref().map(FilePath::new);
    let clock = (Utc::now(), &Local);
    match daily::report(&storage.pool, file, "local", &id, date, clock).await {
        Ok(report) => native_json(StatusCode::OK, json!(report), headers),
        Err(error @ DailyError::NotDue(_)) => refused(error.to_string()),
        Err(error) => unavailable(UNAVAILABLE, &id, &error, headers),
    }
}
