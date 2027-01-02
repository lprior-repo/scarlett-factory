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
    let loaded = stages::load(&context.pool, &scope, id)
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
        json!({
            "id": stage.id,
            "name": stage.name,
            "handler": stage.handler,
            "status": stage.status,
            "node_id": stage.node_id,
            "visit": stage.visit,
            "usage": stage.usage,
            "started_at": stage.started_at,
            "wall_time_ms": wall_time_ms,
        })
    }).collect::<Vec<_>>();
    Ok(json(json!({"data": data, "meta": {"has_more": false}})))
}

pub(super) async fn context_window(
    _request: RequestView<'_>,
    context: &Context,
    id: &str,
    stage_id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    let loaded = stages::load(&context.pool, &scope, id)
        .await
        .map_err(runtime)?
        .ok_or_else(|| ApiError::not_found("Run not found."))?;
    let stage = loaded
        .projection
        .stages
        .iter()
        .find(|stage| stage.id == stage_id)
        .ok_or_else(|| ApiError::not_found("Stage not found."))?;
    let (reason, message) = if stage.handler == "agent" {
        (
            "not_observed",
            "No context-window snapshot has been observed for this stage.",
        )
    } else {
        (
            "not_agent_stage",
            "Context-window data is only available for agent stages.",
        )
    };
    Ok(json(json!({
        "stage_id": stage.id,
        "available": false,
        "unavailable_reason": reason,
        "provider": null,
        "model": null,
        "context_window_tokens": null,
        "input_tokens": null,
        "usage_percent": null,
        "count_method": null,
        "generated_at": null,
        "event_seq": null,
        "staleness": "unavailable",
        "breakdown": [],
        "warnings": [{"code": reason, "message": message}],
    })))
}
