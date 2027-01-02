use axum::{
    Extension, Router,
    routing::{any, post, put},
};

use super::*;

pub(super) fn router(boards: Router<Original>) -> Router<Original> {
    Router::new()
        .route("/web/intake/bindings", any(intake_catalog::handle))
        .route("/web/intake/config", any(intake_catalog::handle))
        .route(
            "/web/intake/label-routes",
            any(intake_catalog::handle),
        )
        .route("/web/intake/sources", any(intake_catalog::handle))
        .route("/web/intake/items", any(intake_catalog::handle))
        .route("/web/intake/items/import", any(intake_catalog::handle))
        .route(
            "/web/agent-controller/{controllerId}/skills/prepare",
            any(agent_skills::prepare),
        )
        .route(
            "/web/agent-controller/{controllerId}/skills/invoke",
            any(agent_skills::invoke),
        )
        .route("/web/factory/skills", any(skill_catalog::handle))
        .route(
            "/web/factory/projects",
            any(projects_or_original).post(project_create::handle),
        )
        .route(
            "/web/factory/projects/{id}",
            any(project_or_original).delete(project_delete::handle),
        )
        .route(
            "/web/factory/projects/{id}/source-control-catalog",
            any(route_registry_api::fallback).get(source_control_catalog),
        )
        .route(
            "/web/factory/projects/{id}/source-control-connections",
            any(route_registry_api::fallback)
                .get(source_control_connections_or_original)
                .post(source_control_connection_create),
        )
        .route(
            "/web/factory/projects/{id}/feed-events",
            any(feed_events::handle),
        )
        .route("/web/factory/projects/{id}/audit", any(audit_route))
        .route(
            "/web/factory/projects/{id}/skills",
            any(skill_write_routes::collection),
        )
        .route(
            "/web/factory/projects/{id}/skills/{name}",
            any(skill_write_routes::named),
        )
        .route(
            "/web/factory/projects/{id}/sandbox-envs",
            any(sandbox_env_routes::collection),
        )
        .route(
            "/web/factory/projects/{id}/sandbox-envs/{name}",
            any(sandbox_env_routes::named),
        )
        .merge(boards)
        .merge(project_source_control_routes::router())
        .route(
            "/web/factory/projects/{id}/work-items",
            any(work_items_or_original).post(work_item_create_route::handle),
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
            any(session_repository::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/rust-gates",
            axum::routing::get(rust_gates::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/working-pull-request",
            put(work_item_working_pr::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/automation-runs",
            post(automation_runs::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/transition",
            any(route_registry_api::fallback).post(work_item_transition::handle),
        )
        .route(
            "/web/factory/projects/{id}/runs/start",
            any(route_registry_api::fallback).post(manual_run_preflight::handle),
        )
        .route(
            "/web/factory/work-items/{id}",
            any(work_item_patch_route::handle).delete(work_item_delete::handle),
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
            post(decision_actions::handle)
                .layer(Extension(decision_actions::Action::Approve)),
        )
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/dismiss",
            post(decision_actions::handle)
                .layer(Extension(decision_actions::Action::Dismiss)),
        )
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/retry",
            post(decision_actions::handle)
                .layer(Extension(decision_actions::Action::Retry)),
        )
        .route(
            "/web/factory/projects/{id}/attention",
            any(attention_list::handle),
        )
        .route(
            "/web/factory/projects/{id}/attention/read-all",
            post(attention_bulk::handle),
        )
        .route(
            "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/{action}",
            post(attention_receipts::handle),
        )
        .route(
            "/web/factory/projects/{id}/run-queue",
            any(run_queue_or_original),
        )
        .route("/web/factory/projects/{id}/fleet", any(route_registry_api::fallback).get(cost_routes::project_fleet))
        .route("/web/factory/projects/{id}/budget-center", any(route_registry_api::fallback).get(cost_routes::budget_center).post(cost_routes::budget_center))
        .route("/web/factory/projects/{id}/capacity-holds", any(route_registry_api::fallback).get(cost_routes::capacity_holds))
        .route("/web/factory/projects/{id}/routing-review", any(route_registry_api::fallback).get(cost_routes::routing_review).post(cost_routes::routing_review))
        .route("/web/factory/projects/{id}/capacity-grants", any(route_registry_api::fallback).post(cost_routes::capacity_grant))
        .route("/web/factory/projects/{id}/work-items/{item}/planning-defer", any(route_registry_api::fallback).post(cost_routes::planning_defer))
        .route("/web/factory/projects/{id}/work-items/{item}/planning-resume", any(route_registry_api::fallback).post(cost_routes::planning_resume))
        .route(
            "/web/factory/projects/{id}/cost-budgets",
            any(route_registry_api::fallback)
                .get(cost_routes::budgets)
                .post(cost_routes::create_budget),
        )
        .route(
            "/web/factory/projects/{id}/cost-budgets/{budgetId}",
            any(route_registry_api::fallback)
                .put(cost_routes::update_budget)
                .delete(cost_routes::delete_budget),
        )
        .route(
            "/web/factory/projects/{id}/cost-approvals",
            any(route_registry_api::fallback).get(cost_routes::approvals),
        )
        .route(
            "/web/factory/projects/{id}/cost-approvals/{approvalId}/approve",
            any(route_registry_api::fallback).post(cost_routes::approve_approval),
        )
        .route(
            "/web/factory/projects/{id}/cost-approvals/{approvalId}/dismiss",
            any(route_registry_api::fallback).post(cost_routes::dismiss_approval),
        )
        .route(
            "/web/factory/projects/{id}/cost-routing",
            any(route_registry_api::fallback).get(cost_routes::project_routing),
        )
        .route(
            "/web/factory/projects/{id}/routing-recommendations",
            any(route_registry_api::fallback).get(cost_routes::recommendations),
        )
        .route(
            "/web/factory/projects/{id}/routing-recommendations/{recommendationId}/approve",
            any(route_registry_api::fallback).post(cost_routes::approve_recommendation),
        )
        .route(
            "/web/factory/projects/{id}/routing-recommendations/{recommendationId}/dismiss",
            any(route_registry_api::fallback).post(cost_routes::dismiss_recommendation),
        )
}
