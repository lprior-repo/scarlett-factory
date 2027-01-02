use crate::request_view::RequestView;
use axum::response::Response;
use scarlett_runtime::api_runs::stages;
use serde_json::json;

use super::{Context, json, run_id, runtime};
use crate::units::contract::ApiError;

pub(super) async fn list(
    _request: RequestView<'_>,
    context: &Context,
    id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    let loaded = stages::load_with_usage(&context.pool, &scope, id)
        .await
        .map_err(runtime)?
        .ok_or_else(|| ApiError::not_found("Run not found."))?;
    let mut stages = loaded.projection.stages;
    stages.sort_by_key(|stage| stage.first_event_seq);
    let data = stages.iter().map(|stage| {
        let wall_time_ms = match (stage.started_at, stage.finished_at) {
            (Some(started), Some(finished)) => Some(
                (finished - started)
                    .num_milliseconds()
                    .max(0) as u64,
            ),
            _ => None,
        };
        let mut summary = json!({
            "id": stage.id,
            "name": stage.name,
            "handler": stage.handler,
            "status": stage.status,
            "node_id": stage.node_id,
            "visit": stage.visit,
            "usage": stage.usage,
            "started_at": stage.started_at,
            "wall_time_ms": wall_time_ms,
        });
        if let Some(branch) = &stage.branch {
            summary["parallel_group_id"] = json!(branch.group_id);
            summary["parallel_branch_index"] = json!(branch.index);
        }
        summary
    }).collect::<Vec<_>>();
    Ok(json(json!({"data": data, "meta": {"has_more": false}})))
}

pub(super) async fn context_window(
    request: RequestView<'_>,
    context: &Context,
    id: &str,
    stage_id: &str,
) -> Result<Response, ApiError> {
    if *request.method != axum::http::Method::GET {
        return Err(ApiError::new(axum::http::StatusCode::METHOD_NOT_ALLOWED, "Method not allowed."));
    }
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    let stage_id = crate::spa::percent_decode(stage_id)
        .ok_or_else(|| ApiError::bad_request("Invalid stage ID."))?;
    let window = stages::context_window(&context.pool, &scope, id, &stage_id)
        .await
        .map_err(runtime)?
        .ok_or_else(|| ApiError::not_found("Stage not found."))?;
    Ok(json(window))
}
