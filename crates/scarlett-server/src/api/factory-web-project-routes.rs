use axum::{
    Extension, Router,
    routing::{any, post, put},
};

use super::*;

pub(super) fn router(boards: Router<Original>) -> Router<Original> {
    Router::new()
        .route("/web/intake/bindings", any(factory_intake_catalog::handle))
        .route("/web/intake/config", any(factory_intake_catalog::handle))
        .route(
            "/web/intake/label-routes",
            any(factory_intake_catalog::handle),
        )
        .route("/web/intake/sources", any(factory_intake_catalog::handle))
        .route("/web/intake/items", any(factory_intake_catalog::handle))
        .route(
            "/web/agent-controller/{controllerId}/skills/prepare",
            any(factory_agent_skills::prepare),
        )
        .route(
            "/web/agent-controller/{controllerId}/skills/invoke",
            any(factory_agent_skills::invoke),
        )
        .route("/web/factory/skills", any(factory_skill_catalog::handle))
        .route(
            "/web/factory/projects",
            any(projects_or_original).post(factory_project_create::handle),
        )
        .route(
            "/web/factory/projects/{id}",
            any(project_or_original).delete(factory_project_delete::handle),
        )
        .route(
            "/web/factory/projects/{id}/source-control-catalog",
            any(factory_route_registry::fallback).get(source_control_catalog),
        )
        .route(
            "/web/factory/projects/{id}/source-control-connections",
            any(factory_route_registry::fallback)
                .get(source_control_connections_or_original)
                .post(source_control_connection_create),
        )
        .route(
            "/web/factory/projects/{id}/feed-events",
            any(factory_feed_events::handle),
        )
        .route("/web/factory/projects/{id}/audit", any(audit_route))
        .route(
            "/web/factory/projects/{id}/skills",
            any(factory_skill_write_routes::collection),
        )
        .route(
            "/web/factory/projects/{id}/skills/{name}",
            any(factory_skill_write_routes::named),
        )
        .route(
            "/web/factory/projects/{id}/sandbox-envs",
            any(factory_sandbox_env_routes::collection),
        )
        .route(
            "/web/factory/projects/{id}/sandbox-envs/{name}",
            any(factory_sandbox_env_routes::named),
        )
        .merge(boards)
        .merge(factory_project_source_control_routes::router())
        .route(
            "/web/factory/projects/{id}/work-items",
            any(work_items_or_original).post(factory_work_item_create_route::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/activity",
            any(work_items_or_original),
        )
        .route(
            "/web/factory/projects/{id}/work-items/filter-options",
            any(work_items_or_original),
        )
        .route(
            "/web/factory/projects/{id}/work-items/starters",
            any(work_item_starters_or_original),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/session-repository",
            any(factory_session_repository::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/working-pull-request",
            put(factory_work_item_working_pr::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/automation-runs",
            post(factory_automation_runs::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/transition",
            any(factory_route_registry::fallback).post(factory_work_item_transition::handle),
        )
        .route(
            "/web/factory/projects/{id}/runs/start",
            any(factory_route_registry::fallback).post(factory_manual_run_preflight::handle),
        )
        .route(
            "/web/factory/work-items/{id}",
            any(factory_work_item_patch_route::handle).delete(factory_work_item_delete::handle),
        )
        .route(
            "/web/factory/projects/{id}/session-rows",
            any(session_rows_or_original),
        )
        .route(
            "/web/factory/projects/{id}/session-activity",
            any(session_rows_or_original),
        )
        .route("/web/factory/projects/{id}/decisions", any(decisions_route))
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/approve",
            post(factory_decision_actions::handle)
                .layer(Extension(factory_decision_actions::Action::Approve)),
        )
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/dismiss",
            post(factory_decision_actions::handle)
                .layer(Extension(factory_decision_actions::Action::Dismiss)),
        )
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/retry",
            post(factory_decision_actions::handle)
                .layer(Extension(factory_decision_actions::Action::Retry)),
        )
        .route(
            "/web/factory/projects/{id}/attention",
            any(factory_attention_list::handle),
        )
        .route(
            "/web/factory/projects/{id}/attention/read-all",
            post(factory_attention_bulk::handle),
        )
        .route(
            "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/{action}",
            post(factory_attention_receipts::handle),
        )
        .route(
            "/web/factory/projects/{id}/run-queue",
            any(run_queue_or_original),
        )
}
