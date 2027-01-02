use crate::request_view::RequestView;
use axum::response::Response;
use scarlett_runtime::api_runs::{
    EventSource, FollowConfig, FollowFrom, StreamPageRequest, follow_guarded,
};
use serde_json::json;

use super::{Context, attach, json, redactor, run_id, runtime};
use crate::units::contract::stream::{Encoding, run_api_page, follow_response};
use crate::units::contract::{ApiError, ApiPrincipal, PrincipalKind};

pub(super) async fn list(
    request: RequestView<'_>,
    context: &Context,
    id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    scarlett_runtime::api_runs::get(&context.pool, &scope, id)
        .await
        .map_err(runtime)?;
    let after = after(request)?.unwrap_or(0);
    let requested = limit(request)?;
    let source = scarlett_runtime::api_runs::PgEventSource::new(context.pool.clone(), scope);
    let page = source
        .read_page(StreamPageRequest {
            run: id,
            after,
            limit: requested.saturating_add(1).min(1000),
        })
        .await
        .map_err(super::internal)?;
    let has_more = page.has_more || page.items.len() > requested;
    let mut items = page.items;
    items.truncate(requested);
    let body = run_api_page(&items, has_more, redactor(request.headers).as_ref())
        .map_err(super::internal)?;
    Ok(json(body))
}

pub(super) async fn attach(
    request: RequestView<'_>,
    context: &Context,
    id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    scarlett_runtime::api_runs::get(&context.pool, &scope, id)
        .await
        .map_err(runtime)?;
    let source = scarlett_runtime::api_runs::PgEventSource::new(context.pool.clone(), scope);
    let from = match after(request)? {
        Some(after) => FollowFrom::After(after),
        None => FollowFrom::Head,
    };
    let principal = request
        .extensions
        .get::<ApiPrincipal>()
        .ok_or_else(ApiError::unauthorized)?;
    match principal.kind() {
        PrincipalKind::Worker { run_id: actual, .. } if *actual == id => {}
        PrincipalKind::Worker { .. } => return Err(ApiError::forbidden()),
        _ => {}
    }
    let guard =
        attach::RunGuard::for_request(&context.pool, principal, context.scope.project_id(), id);
    let following = follow_guarded(
        source,
        id,
        from,
        FollowConfig::default(),
        Some(Box::new(guard)),
    )
    .await
    .map_err(super::internal)?;
    Ok(follow_response(
        following,
        Encoding::RunApiSse,
        redactor(request.headers),
    ))
}

pub(super) fn after(request: RequestView<'_>) -> Result<Option<u64>, ApiError> {
    match query(request, "after") {
        Some(value) => value
            .parse::<u64>()
            .map(Some)
            .map_err(|_| ApiError::bad_request("after must be a non-negative integer")),
        None => last_event_id(request),
    }
}

fn last_event_id(request: RequestView<'_>) -> Result<Option<u64>, ApiError> {
    let Some(value) = request.headers.get("last-event-id") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .map_err(|_| ApiError::bad_request("invalid Last-Event-ID"))?;
    value
        .parse::<u64>()
        .map(Some)
        .map_err(|_| ApiError::bad_request("invalid Last-Event-ID"))
}

fn limit(request: RequestView<'_>) -> Result<usize, ApiError> {
    let Some(value) = query(request, "limit") else {
        return Ok(100);
    };
    let limit = value
        .parse::<usize>()
        .map_err(|_| ApiError::bad_request("limit must be an integer"))?;
    if limit == 0 {
        return Err(ApiError::bad_request("limit must be greater than 0"));
    }
    Ok(limit.min(1000))
}

pub(super) fn query<'a>(request: RequestView<'a>, name: &str) -> Option<&'a str> {
    request.uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

#[allow(dead_code)]
fn empty() -> Response {
    json(json!({"data": [], "meta": {"has_more": false}}))
}
