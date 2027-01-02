use axum::{Extension, extract::{Path, Request, rejection::PathRejection}, http::StatusCode, response::Response};
use chrono::{Datelike, NaiveDate, Utc};
use scarlett_runtime::pg::{fleet::lane_capacity, planning_deferrals::{self, DeferralError}};
use serde_json::{Value, json};

use super::{Failure, RouteResult, authorize, body, database, idempotency_key, invalid_query, mutation_response, project_not_found, project_path, routing::require_project_owner, string};
use super::super::ProjectReads;

pub(in crate::units) async fn capacity_holds(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let project = match project_path(path) {
        Ok(project) => project,
        Err(error) => return mutation_response(Err(error), request.headers()),
    };
    let authorized = authorize(&storage, &request, project);
    let (parts, _) = request.into_parts();
    let result = async {
        let scope = authorized.await?;
        let item = match parts.uri.query() {
            None => None,
            Some(query) => Some(query.strip_prefix("item=").filter(|id| uuid::Uuid::parse_str(id).is_ok()).ok_or_else(invalid_query)?),
        };
        let project = project.to_string();
        let holds = match item {
            Some(item) => lane_capacity::read_hold(&storage.pool, &scope.org, &project, item).await.map_err(|_| database())?.into_iter().collect(),
            None => lane_capacity::read_holds(&storage.pool, &scope.org, &project).await.map_err(|_| database())?,
        };
        let deferrals = planning_deferrals::read_current(&storage.pool, &scope.org, &project).await.map_err(|_| database())?;
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let owner = super::routing::is_project_owner(&mut tx, &scope).await?;
        tx.commit().await.map_err(|_| database())?;
        let holds: Vec<_> = holds.into_iter().map(|hold| json!({
            "workItemId": hold.work_item_id, "lane": hold.lane, "tier": hold.tier,
            "period": hold.month_start, "unitKind": hold.unit_kind, "unitsNeeded": hold.units_needed,
            "unitsFree": hold.units_free, "reason": hold.reason,
        })).collect();
        Ok(json!({"holds": holds, "deferrals": deferrals, "canManage": owner}))
    }.await;
    mutation_response(result, &parts.headers)
}

fn grant_error() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, "invalid_capacity_grant", "Specify a lane, tier, current UTC month, unit kind, 1–10000 units, and a reason.")
}

pub(in crate::units) async fn capacity_grant(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let response_headers = request.headers().clone();
    let result = async {
        let project = project_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let (headers, _, input) = body(request).await?;
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        require_project_owner(&mut tx, &scope).await?;
        tx.commit().await.map_err(|_| database())?;
        let lane = string(&input, "lane", 128).map_err(|_| grant_error())?;
        let tier = string(&input, "tier", 64).map_err(|_| grant_error())?;
        let reason = string(&input, "reason", 2048).map_err(|_| grant_error())?;
        let unit_kind = string(&input, "unitKind", 16).map_err(|_| grant_error())?;
        let units = input.get("units").and_then(Value::as_i64).filter(|n| (1..=10_000).contains(n)).ok_or_else(grant_error)?;
        let period = string(&input, "period", 10).ok().and_then(|raw| raw.parse::<NaiveDate>().ok()).ok_or_else(grant_error)?;
        if !matches!(unit_kind, "items" | "size_units") || Some(period) != Utc::now().date_naive().with_day(1) {
            return Err(grant_error());
        }
        let key = idempotency_key(&headers)?;
        let id = lane_capacity::grant_capacity(&storage.pool, &scope.org, &project.to_string(), lane, tier, period, unit_kind, units, &scope.actor, reason, &key).await.map_err(|error| match error {
            sqlx::Error::Protocol(message) if message == "invalid capacity grant" => grant_error(),
            sqlx::Error::Protocol(_) => Failure::new(StatusCode::CONFLICT, "capacity_grant_conflict", "The grant conflicts with current capacity or an earlier request. Refresh the hold before trying again."),
            _ => database(),
        })?;
        Ok(json!({"grantId": id}))
    }.await;
    mutation_response(result, &response_headers)
}

fn deferral_error(error: DeferralError) -> Failure {
    match error {
        DeferralError::MissingItem => Failure::new(StatusCode::NOT_FOUND, "work_item_not_found", "Work item not found."),
        DeferralError::ActiveRun => Failure::new(StatusCode::CONFLICT, "active_run", "The work item has an active run or claim."),
        DeferralError::AlreadyDeferred => Failure::new(StatusCode::CONFLICT, "already_deferred", "The work item is already deferred."),
        DeferralError::NotDeferred => Failure::new(StatusCode::CONFLICT, "not_deferred", "The work item is not deferred."),
        DeferralError::InvalidDate => Failure::new(StatusCode::BAD_REQUEST, "invalid_deferral_date", "Choose a future UTC date."),
        DeferralError::Storage(_) => database(),
    }
}

async fn planning_change(storage: ProjectReads, path: Result<Path<(String, String)>, PathRejection>, request: Request, resume: bool) -> RouteResult<Value> {
    let Path((id, item)) = path.map_err(|_| project_not_found())?;
    let project = project_path(Ok(Path(id)))?;
    let scope = authorize(&storage, &request, project).await?;
    let project = project.to_string();
    let mut tx = storage.pool.begin().await.map_err(|_| database())?;
    require_project_owner(&mut tx, &scope).await?;
    let result = if resume {
        planning_deferrals::resume(&mut tx, &scope.org, &project, &item, &scope.actor).await
    } else {
        let (_, _, input) = body(request).await?;
        let reason = string(&input, "reason", 2048).map_err(|_| Failure::new(StatusCode::BAD_REQUEST, "invalid_deferral_reason", "A reason is required."))?;
        let until = match input.get("untilDate") {
            None | Some(Value::Null) => None,
            Some(raw) => Some(raw.as_str().and_then(|raw| raw.parse().ok()).ok_or_else(|| deferral_error(DeferralError::InvalidDate))?),
        };
        planning_deferrals::defer(&mut tx, &scope.org, &project, &item, &scope.actor, reason, until).await
    };
    if matches!(&result, Ok(_) | Err(DeferralError::NotDeferred)) {
        tx.commit().await.map_err(|_| database())?;
    }
    Ok(json!({"deferralId": result.map_err(deferral_error)?}))
}

pub(in crate::units) async fn planning_defer(Extension(storage): Extension<ProjectReads>, path: Result<Path<(String, String)>, PathRejection>, request: Request) -> Response {
    let headers = request.headers().clone();
    mutation_response(planning_change(storage, path, request, false).await, &headers)
}

pub(in crate::units) async fn planning_resume(Extension(storage): Extension<ProjectReads>, path: Result<Path<(String, String)>, PathRejection>, request: Request) -> Response {
    let headers = request.headers().clone();
    mutation_response(planning_change(storage, path, request, true).await, &headers)
}
