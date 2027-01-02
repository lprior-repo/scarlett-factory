#![forbid(unsafe_code)]

use rig_reqwest::reqwest;
use scarlett_core::domain::{
    hono_query as factory_hono_query, intake_board_compile as factory_intake_board_compile,
    intake_board_migrations as factory_intake_board_migrations,
    intake_order_compare as factory_intake_order_compare,
    intake_order_input as factory_intake_order_input, js_fault as factory_js_fault,
    metrics as factory_metrics, scores_json as factory_scores_json,
    session_cards as factory_session_cards, work_item_wire as factory_work_item_wire,
};
use scarlett_runtime::adapters::{
    automation_ingress as factory_automation_ingress, boards as factory_boards,
    card_decisions as factory_card_decisions, intake_bindings as factory_intake_bindings,
    intake_history as factory_intake_history, oauth_complete as factory_oauth_complete,
    oauth_sessions as factory_oauth_sessions, run_start_session as factory_run_start_session,
    session_title_threads as factory_session_title_threads,
    skill_overrides_write as factory_skill_overrides_write,
    source_control_settings_write as factory_source_control_settings_write,
};
#[path = "factory-background-tasks.rs"]
pub(crate) mod background_tasks;
#[path = "fabro/definitions.rs"]
pub mod fabro_definitions;
#[cfg(test)]
#[path = "factory-mounted-contracts.rs"]
mod factory_mounted_contracts;
#[path = "factory-scarlett-api-auth.rs"]
mod factory_scarlett_api_auth;
#[path = "factory-scarlett-api-conversations.rs"]
mod factory_scarlett_api_conversations;
#[cfg(test)]
#[path = "factory-scarlett-api-conversations-mounted-tests.rs"]
mod factory_scarlett_api_conversations_mounted_tests;
#[path = "factory-observability-analytics/mod.rs"]
mod observability_analytics;
#[path = "parity/mod.rs"]
pub mod parity;

#[path = "factory-scarlett-api-responses.rs"]
mod factory_scarlett_api_responses;
#[cfg(test)]
#[path = "factory-scarlett-api-responses-mounted-tests.rs"]
mod factory_scarlett_api_responses_mounted_tests;

#[cfg_attr(not(test), allow(dead_code))]
#[path = "fabro/mod.rs"]
pub(crate) mod fabro;
#[path = "factory-api-reference.rs"]
mod factory_api_reference;
#[path = "factory-api-root.rs"]
mod factory_api_root;
#[path = "factory-public-origin.rs"]
mod factory_public_origin;

#[path = "factory-agent-skills.rs"]
mod factory_agent_skills;
#[path = "factory-attention-bulk.rs"]
mod factory_attention_bulk;
#[path = "factory-attention-cursor.rs"]
mod factory_attention_cursor;
#[path = "factory-attention-list.rs"]
mod factory_attention_list;
#[path = "factory-attention-page.rs"]
mod factory_attention_page;
#[path = "factory-attention-query.rs"]
mod factory_attention_query;
#[path = "factory-attention-receipts.rs"]
mod factory_attention_receipts;
#[path = "factory-audit-read.rs"]
mod factory_audit_read;
#[path = "factory-audit-write.rs"]
mod factory_audit_write;

#[path = "factory-automation-runs.rs"]
mod factory_automation_runs;
#[path = "factory-board-compile-errors.rs"]
mod factory_board_compile_errors;
#[path = "factory-board-create.rs"]
mod factory_board_create;
#[path = "factory-board-cursors.rs"]
mod factory_board_cursors;
#[path = "factory-board-delete.rs"]
mod factory_board_delete;
#[path = "factory-board-phase-related.rs"]
mod factory_board_phase_related;
#[path = "factory-board-phases.rs"]
mod factory_board_phases;
#[path = "factory-board-reads.rs"]
mod factory_board_reads;
#[path = "factory-board-replace.rs"]
mod factory_board_replace;
#[path = "factory-board-routes.rs"]
mod factory_board_routes;
#[path = "factory-board-shape-issues.rs"]
mod factory_board_shape_issues;

#[path = "factory-build-history.rs"]
mod factory_build_history;
#[path = "factory-card-activity-read.rs"]
mod factory_card_activity_read;

#[path = "factory-card-search.rs"]
mod factory_card_search;
#[path = "factory-catalog-custom-reads.rs"]
mod factory_catalog_custom_reads;
#[path = "factory-catalog-routes.rs"]
mod factory_catalog_routes;
#[path = "factory-custom-provider-readiness.rs"]
pub(crate) mod factory_custom_provider_readiness;
#[path = "factory-custom-providers.rs"]
mod factory_custom_providers;
#[path = "factory-decision-actions.rs"]
mod factory_decision_actions;
#[path = "factory-decision-attention.rs"]
mod factory_decision_attention;
#[path = "factory-decision-attention-sql.rs"]
mod factory_decision_attention_sql;
#[path = "factory-decision-kickoff.rs"]
mod factory_decision_kickoff;
#[path = "factory-decision-list.rs"]
mod factory_decision_list;
#[path = "factory-decision-query.rs"]
mod factory_decision_query;
#[path = "factory-decision-retry.rs"]
mod factory_decision_retry;
#[path = "factory-manual-run-consent.rs"]
mod factory_manual_run_consent;

#[path = "factory-dispatch-runtime.rs"]
mod factory_dispatch_runtime;
#[path = "factory-dispatch-supervisor.rs"]
mod factory_dispatch_supervisor;
#[path = "factory-environment.rs"]
mod factory_environment;
#[path = "factory-environment-patch-input.rs"]
mod factory_environment_patch_input;
#[path = "factory-environment-patch-repositories.rs"]
mod factory_environment_patch_repositories;
#[path = "factory-environment-patch-route.rs"]
mod factory_environment_patch_route;
#[path = "factory-features.rs"]
mod factory_features;
#[path = "factory-feed-events.rs"]
mod factory_feed_events;
#[path = "factory-filter-options.rs"]
mod factory_filter_options;
#[cfg(test)]
#[path = "factory-fleet-mounted-tests.rs"]
mod factory_fleet_mounted_tests;
#[path = "factory-fleet-status.rs"]
mod factory_fleet_status;
#[path = "factory-github-pat.rs"]
mod factory_github_pat;
#[path = "factory-gitlab-project-identity-store.rs"]
mod factory_gitlab_identity_store;
#[path = "factory-health.rs"]
mod factory_health;

#[path = "factory-http-snapshot.rs"]
mod factory_http_snapshot;

#[path = "factory-json-schema.rs"]
mod factory_json_schema;

#[path = "factory-intake-bootstrap.rs"]
mod factory_intake_bootstrap;
#[path = "factory-intake-catalog.rs"]
mod factory_intake_catalog;
#[path = "factory-intake-config.rs"]
mod factory_intake_config;
#[path = "factory-intake-dry-run.rs"]
mod factory_intake_dry_run;
#[path = "factory-intake-dry-sample.rs"]
mod factory_intake_dry_sample;

#[path = "factory-intake-history-routes.rs"]
mod factory_intake_history_routes;
#[path = "factory-intake-init.rs"]
pub(crate) mod factory_intake_init;
#[path = "factory-intake-mutation-route.rs"]
mod factory_intake_mutation_route;

#[path = "factory-intake-order-routes.rs"]
mod factory_intake_order_routes;
#[path = "factory-intake-order-store.rs"]
mod factory_intake_order_store;
#[path = "factory-intake-reads.rs"]
mod factory_intake_reads;
#[path = "factory-intake-registry.rs"]
mod factory_intake_registry;
#[path = "factory-intake-reroute-store.rs"]
mod factory_intake_reroute_store;
#[path = "factory-intake-route-again.rs"]
mod factory_intake_route_again;
#[path = "factory-intake-route-again-arrival.rs"]
mod factory_intake_route_again_arrival;
#[path = "factory-intake-route-again-file.rs"]
mod factory_intake_route_again_file;
#[path = "factory-intake-route-again-queue.rs"]
mod factory_intake_route_again_queue;
#[path = "factory-intake-route-again-worker.rs"]
mod factory_intake_route_again_worker;
#[path = "factory-intake-route-edit.rs"]
mod factory_intake_route_edit;
#[path = "factory-intake-route-edit-input.rs"]
mod factory_intake_route_edit_input;
#[path = "factory-intake-route-reorder.rs"]
mod factory_intake_route_reorder;
#[path = "factory-intake-rules.rs"]
mod factory_intake_rules;
#[path = "factory-intake-sample.rs"]
mod factory_intake_sample;
#[path = "factory-intake-sources.rs"]
pub(crate) mod factory_intake_sources;
#[path = "factory-intake-test.rs"]
mod factory_intake_test;
#[path = "factory-intake-test-history.rs"]
mod factory_intake_test_history;
#[path = "factory-intake-test-item.rs"]
mod factory_intake_test_item;
#[path = "factory-intake-test-move.rs"]
mod factory_intake_test_move;
#[path = "factory-integration-readiness.rs"]
mod factory_integration_readiness;

use scarlett_core::domain::js_text as factory_js_text;
#[path = "factory-browser.rs"]
pub(crate) mod browser;
#[path = "factory-agent-knowledge-context.rs"]
mod factory_agent_knowledge_context;
#[path = "factory-knowledge-binding.rs"]
pub(in crate::units) mod factory_knowledge_binding;
#[path = "factory-knowledge-tools/mod.rs"]
pub(in crate::units) mod factory_knowledge_tools;
#[cfg(test)]
#[path = "factory-knowledge-tools-tests.rs"]
mod factory_knowledge_tools_tests;
#[cfg(test)]
#[path = "factory-agent-knowledge-context-tests.rs"]
mod factory_agent_knowledge_context_tests;
#[cfg(test)]
#[path = "factory-knowledge-binding-tests.rs"]
mod factory_knowledge_binding_tests;
#[path = "factory-agent-lifecycle-routes.rs"]
mod factory_agent_lifecycle_routes;
#[path = "factory-agent-lifecycle-runtime.rs"]
pub(crate) mod factory_agent_lifecycle_runtime;
#[path = "factory-agent-queue-input.rs"]
mod factory_agent_queue_input;
#[cfg(test)]
#[path = "factory-agent-queue-mounted-tests.rs"]
mod factory_agent_queue_mounted_tests;
#[path = "factory-agent-thread-subscription.rs"]
mod factory_agent_thread_subscription;
#[cfg(test)]
pub(crate) use factory_agent_queue_mounted_tests::Loopback as FleetLoopback;
#[path = "factory-manual-run-preflight.rs"]
mod factory_manual_run_preflight;
#[path = "factory-manual-run-start.rs"]
pub(crate) mod factory_manual_run_start;
#[path = "factory-scarlett-api-agent-controller.rs"]
mod factory_scarlett_api_agent_controller;
#[path = "factory-scarlett-api-agent-generate.rs"]
pub(crate) mod factory_scarlett_api_agent_generate;
#[path = "factory-scarlett-api-agent-subscribe.rs"]
mod factory_scarlett_api_agent_subscribe;
#[path = "factory-scarlett-api-agents.rs"]
mod factory_scarlett_api_agents;
#[path = "factory-scarlett-api-background-tasks.rs"]
mod factory_scarlett_api_background_tasks;
#[path = "factory-scarlett-api-builder.rs"]
mod factory_scarlett_api_builder;
#[path = "factory-scarlett-api-datasets.rs"]
pub(crate) mod factory_scarlett_api_datasets;
pub(crate) use factory_scarlett_api_datasets::managed::ManagedDatasetRuntime;
pub(crate) use factory_scarlett_api_datasets::targeted_scoring::ScoringRuntime;
#[path = "factory-observability-trace-aggregate.rs"]
mod factory_observability_trace_aggregate;
#[path = "factory-scarlett-api-gate.rs"]
pub(crate) mod factory_scarlett_api_gate;
#[path = "factory-scarlett-api-knowledge.rs"]
mod factory_scarlett_api_knowledge;
#[cfg(test)]
#[path = "factory-scarlett-api-knowledge-tests.rs"]
mod factory_scarlett_api_knowledge_tests;
#[path = "factory-scarlett-api-logs.rs"]
mod factory_scarlett_api_logs;
#[path = "factory-scarlett-api-mcp.rs"]
mod factory_scarlett_api_mcp;
#[path = "factory-scarlett-api-memory.rs"]
mod factory_scarlett_api_memory;
#[path = "factory-scarlett-api-observability.rs"]
mod factory_scarlett_api_observability;
#[path = "factory-scarlett-api-observability-span-query.rs"]
mod factory_scarlett_api_observability_span_query;
#[cfg(test)]
#[path = "factory-scarlett-api-observability-span-query-tests.rs"]
mod factory_scarlett_api_observability_span_query_tests;
#[path = "factory-scarlett-api-providers.rs"]
mod factory_scarlett_api_providers;
#[path = "factory-scarlett-api-schedules.rs"]
mod factory_scarlett_api_schedules;
#[path = "factory-observability-date-input.rs"]
mod observability_date_input;
#[path = "factory-observability-discovery.rs"]
mod observability_discovery;
#[path = "factory-observability-events.rs"]
mod observability_events;
#[path = "factory-observability-feedback-breakdown.rs"]
mod observability_feedback_breakdown;
#[cfg(test)]
#[path = "factory-observability-feedback-breakdown-tests.rs"]
mod observability_feedback_breakdown_tests;
#[path = "factory-observability-feedback-percentiles.rs"]
mod observability_feedback_percentiles;
#[cfg(test)]
#[path = "factory-observability-feedback-percentiles-tests.rs"]
mod observability_feedback_percentiles_tests;
#[path = "factory-observability-feedback-review.rs"]
mod observability_feedback_review;
#[path = "factory-observability-feedback-timeseries.rs"]
mod observability_feedback_timeseries;
#[cfg(test)]
#[path = "factory-observability-feedback-timeseries-tests.rs"]
mod observability_feedback_timeseries_tests;
#[path = "factory-observability-metric-breakdown.rs"]
mod observability_metric_breakdown;
#[cfg(test)]
#[path = "factory-observability-metric-breakdown-tests.rs"]
mod observability_metric_breakdown_tests;
#[path = "factory-observability-metric-percentiles.rs"]
mod observability_metric_percentiles;
#[cfg(test)]
#[path = "factory-observability-metric-percentiles-tests.rs"]
mod observability_metric_percentiles_tests;
#[path = "factory-observability-metric-timeseries.rs"]
mod observability_metric_timeseries;
#[cfg(test)]
#[path = "factory-observability-metric-timeseries-tests.rs"]
mod observability_metric_timeseries_tests;
#[path = "factory-observability-numeric-aggregate.rs"]
mod observability_numeric_aggregate;
#[path = "factory-observability-numeric-aggregate-query.rs"]
mod observability_numeric_aggregate_query;
#[cfg(test)]
#[path = "factory-observability-project-tests.rs"]
mod observability_project_tests;
#[path = "factory-observability-range.rs"]
mod observability_range;
#[path = "factory-observability-scope.rs"]
pub(crate) mod observability_scope;
#[path = "factory-observability-score-aggregate.rs"]
mod observability_score_aggregate;
#[cfg(test)]
#[path = "factory-observability-score-aggregate-tests.rs"]
mod observability_score_aggregate_tests;
#[path = "factory-observability-score-breakdown.rs"]
mod observability_score_breakdown;
#[cfg(test)]
#[path = "factory-observability-score-breakdown-tests.rs"]
mod observability_score_breakdown_tests;
#[path = "factory-observability-score-filters.rs"]
mod observability_score_filters;
#[path = "factory-observability-score-percentiles.rs"]
mod observability_score_percentiles;
#[cfg(test)]
#[path = "factory-observability-score-percentiles-tests.rs"]
mod observability_score_percentiles_tests;
#[path = "factory-observability-score-timeseries.rs"]
mod observability_score_timeseries;
#[cfg(test)]
#[path = "factory-observability-score-timeseries-tests.rs"]
mod observability_score_timeseries_tests;
#[path = "factory-observability-signal-delete.rs"]
mod observability_signal_delete;
#[path = "factory-observability-signal-delta.rs"]
mod observability_signal_delta;
#[path = "factory-observability-signal-write.rs"]
mod observability_signal_write;
#[path = "factory-observability-span-aggregate.rs"]
mod observability_span_aggregate;
#[path = "factory-observability-store.rs"]
pub(crate) mod observability_store;
#[path = "factory-observability-thread-query.rs"]
mod observability_thread_query;
#[path = "factory-observability-trace-delete.rs"]
mod observability_trace_delete;
#[path = "factory-observability-trace-field-discovery.rs"]
mod observability_trace_field_discovery;
#[path = "factory-observability-trace-query.rs"]
mod observability_trace_query;
#[path = "factory-observability-trace-score.rs"]
pub(crate) mod observability_trace_score;
#[path = "factory-observability-traces.rs"]
mod observability_traces;
#[cfg(test)]
#[path = "factory-observability-traces-ma09-tests.rs"]
mod observability_traces_ma09_tests;
pub(crate) use factory_scarlett_api_schedules::{
    SCHEDULE_DRAIN_BUDGET, ScheduleWake, run_schedules, run_schedules_ma18,
};

pub(crate) async fn run_workflow_recovery(
    storage: ProjectReads,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    factory_scarlett_api_workflows::dynamic::recovery::supervise(storage, stop).await
}

const LEASE_RECOVERY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

pub(crate) async fn recover_start_leases(pool: &sqlx::PgPool) -> (u64, u64) {
    let tasks = match scarlett_runtime::pg::mcp_server::recover_expired(pool).await {
        Ok(failed) => {
            if failed > 0 {
                eprintln!(
                    "MCP task recovery failed {failed} accepted task(s) whose start lease expired"
                );
            }
            failed
        }
        Err(error) => {
            eprintln!("MCP task recovery failed: {error}");
            0
        }
    };
    let scores = match observability_trace_score::recover_interrupted(pool).await {
        Ok(failed) => {
            if failed > 0 {
                eprintln!(
                    "trace score recovery failed {failed} accepted job(s) whose lease expired"
                );
            }
            failed
        }
        Err(error) => {
            eprintln!("trace score recovery failed: {error}");
            0
        }
    };
    (tasks, scores)
}

pub(crate) async fn run_agent_queue_recovery(
    storage: ProjectReads,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    factory_scarlett_api_agent_generate::run_queue_recovery(storage, stop).await
}

pub(crate) async fn run_lease_recovery(
    storage: ProjectReads,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut stop = stop;
    let mut tick = tokio::time::interval(LEASE_RECOVERY_INTERVAL);
    loop {
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return;
                }
            }
            _ = tick.tick() => {}
        }
        if *stop.borrow() {
            return;
        }
        recover_start_leases(&storage.pool).await;
    }
}
#[path = "factory-scarlett-api-scores.rs"]
mod factory_scarlett_api_scores;

#[path = "factory-scarlett-api-stored-agents.rs"]
mod factory_scarlett_api_stored_agents;
#[path = "factory-scarlett-api-stored-extra.rs"]
mod factory_scarlett_api_stored_extra;
#[path = "factory-scarlett-api-stored-resources.rs"]
pub(crate) mod factory_scarlett_api_stored_resources;
#[path = "factory-scarlett-api-vector.rs"]
mod factory_scarlett_api_vector;
#[path = "factory-scarlett-api-vector-pg.rs"]
pub mod factory_scarlett_api_vector_pg;
#[cfg(test)]
#[path = "factory-scarlett-api-vector-pg-tests.rs"]
mod factory_scarlett_api_vector_pg_tests;
#[path = "factory-scarlett-api-workflow-resume.rs"]
mod factory_scarlett_api_workflow_resume;
#[path = "factory-scarlett-api-workflow-stream.rs"]
mod factory_scarlett_api_workflow_stream;
#[path = "factory-scarlett-api-workflows.rs"]
mod factory_scarlett_api_workflows;
pub(crate) const WORKFLOW_PROCESSORS: [(&str, &[&str]); 2] =
    factory_scarlett_api_workflows::PROCESSORS;
#[path = "factory-scarlett-api-workspaces.rs"]
mod factory_scarlett_api_workspaces;
#[path = "factory-scarlett-model-dispatch.rs"]
mod factory_scarlett_model_dispatch;
#[path = "factory-scarlett-task-ids.rs"]
mod factory_scarlett_task_ids;
#[path = "factory-scarlett-task-list.rs"]
mod factory_scarlett_task_list;
#[path = "factory-scarlett-task-state.rs"]
mod factory_scarlett_task_state;
#[path = "factory-scarlett-task-store.rs"]
mod factory_scarlett_task_store;
#[path = "factory-scarlett-task-tools.rs"]
mod factory_scarlett_task_tools;
#[path = "factory-scarlett-tool-input.rs"]
mod factory_scarlett_tool_input;
#[path = "factory-workflow-dynamic-invoke.rs"]
mod factory_workflow_dynamic_invoke;
#[path = "factory-workflow-live-catalog.rs"]
mod factory_workflow_live_catalog;

#[path = "factory-cost-reads.rs"]
mod factory_cost_reads;
#[path = "factory-goals-route.rs"]
mod factory_goals_route;
#[path = "factory-metrics-route.rs"]
mod factory_metrics_route;
#[path = "factory-metrics-storage.rs"]
mod factory_metrics_storage;
#[path = "factory-model-catalog.rs"]
mod factory_model_catalog;
#[path = "factory-model-chat-route.rs"]
mod factory_model_chat_route;
#[path = "factory-model-credential-readiness.rs"]
pub(crate) mod factory_model_credential_readiness;
#[path = "factory-model-credential-reads.rs"]
mod factory_model_credential_reads;
#[path = "factory-model-credential-write.rs"]
mod factory_model_credential_write;
#[path = "factory-model-pack-input.rs"]
mod factory_model_pack_input;
#[path = "factory-model-preferences.rs"]
pub(crate) mod factory_model_preferences;
#[path = "factory-model-projection.rs"]
mod factory_model_projection;
#[path = "factory-model-reasoning.rs"]
mod factory_model_reasoning;
#[cfg(test)]
#[path = "factory-model-selection.rs"]
mod factory_model_selection;
#[path = "factory-models-route.rs"]
mod factory_models_route;

#[path = "factory-gitlab-oauth.rs"]
mod factory_gitlab_oauth;
#[path = "factory-oauth-device.rs"]
mod factory_oauth_device;
#[path = "factory-oauth-device-copilot.rs"]
mod factory_oauth_device_copilot;
#[path = "factory-oauth-device-openai.rs"]
mod factory_oauth_device_openai;
#[path = "factory-oauth-device-xai.rs"]
mod factory_oauth_device_xai;
#[path = "factory-oauth-random.rs"]
mod factory_oauth_random;
#[cfg(test)]
#[path = "factory-oauth-refresh.rs"]
mod factory_oauth_refresh;
#[path = "factory-oauth-routes.rs"]
mod factory_oauth_routes;

#[path = "factory-om-observe-attachments.rs"]
mod factory_om_observe_attachments;
#[path = "factory-parked-approval.rs"]
mod factory_parked_approval;
#[path = "factory-personal-models.rs"]
mod factory_personal_models;
#[path = "factory-project-create.rs"]
mod factory_project_create;
#[path = "factory-project-delete.rs"]
mod factory_project_delete;
#[cfg(test)]
#[path = "factory-project-delete-tests.rs"]
mod factory_project_delete_tests;
#[path = "factory-project-patch.rs"]
pub(crate) mod factory_project_patch;
#[path = "factory-project-source-control-routes.rs"]
mod factory_project_source_control_routes;
#[path = "factory-projects.rs"]
pub(crate) mod factory_projects;
#[path = "factory-provider-config.rs"]
mod factory_provider_config;
#[path = "factory-provider-listing.rs"]
mod factory_provider_listing;
#[path = "factory-queue-health.rs"]
mod factory_queue_health;
#[path = "factory-request-auth.rs"]
pub(crate) mod factory_request_auth;
#[path = "factory-request-gate.rs"]
mod factory_request_gate;
#[path = "factory-route-dispatch-supervisor.rs"]
mod factory_route_dispatch_supervisor;
#[path = "factory-route-registry.rs"]
mod factory_route_registry;
#[path = "factory-router.rs"]
pub(crate) mod factory_router;
#[path = "factory-publication-receipt.rs"]
mod factory_publication_receipt;
#[path = "factory-run-outcome.rs"]
mod factory_run_outcome;
#[path = "factory-run-queue.rs"]
mod factory_run_queue;
#[path = "factory-run-review-scope.rs"]
mod factory_run_review_scope;

#[path = "factory-sandbox-env-input.rs"]
mod factory_sandbox_env_input;
#[path = "factory-sandbox-env-read.rs"]
mod factory_sandbox_env_read;
#[path = "factory-sandbox-env-routes.rs"]
mod factory_sandbox_env_routes;
#[path = "factory-sandbox-env-store.rs"]
mod factory_sandbox_env_store;

#[path = "factory-session-model-policy.rs"]
mod factory_session_model_policy;
#[path = "factory-session-mutations.rs"]
mod factory_session_mutations;
#[path = "factory-session-reads.rs"]
mod factory_session_reads;
#[path = "factory-session-reads-project.rs"]
mod factory_session_reads_project;
#[path = "factory-session-repository.rs"]
mod factory_session_repository;
#[path = "factory-session-rows.rs"]
mod factory_session_rows;
#[path = "factory-session-thread-move.rs"]
mod factory_session_thread_move;
#[path = "factory-session-title.rs"]
mod factory_session_title;
#[path = "factory-session-title-generate.rs"]
mod factory_session_title_generate;

#[cfg(target_os = "linux")]
#[path = "factory-session-workspace.rs"]
pub(crate) mod factory_session_workspace;
#[path = "factory-skill-catalog.rs"]
mod factory_skill_catalog;
#[path = "factory-skill-originals.rs"]
mod factory_skill_originals;
#[path = "factory-skill-overrides-read.rs"]
mod factory_skill_overrides_read;

#[path = "factory-skill-write-routes.rs"]
mod factory_skill_write_routes;
#[path = "factory-skill-write-validation.rs"]
mod factory_skill_write_validation;
#[path = "factory-skill-yaml.rs"]
mod factory_skill_yaml;
#[path = "factory-source-control-connection-create.rs"]
mod factory_source_control_connection_create;
#[path = "factory-source-control-reads.rs"]
mod factory_source_control_reads;
#[path = "factory-source-control-session-create.rs"]
mod factory_source_control_session_create;
#[path = "factory-source-control-sessions.rs"]
mod factory_source_control_sessions;

#[path = "factory-source-control-settings-write-route.rs"]
mod factory_source_control_settings_write_route;
#[path = "factory-stage-message.rs"]
mod factory_stage_message;
#[path = "factory-starter-counts.rs"]
mod factory_starter_counts;
#[path = "factory-status-voice.rs"]
pub(crate) mod factory_status_voice;
#[path = "factory-stored-judge-runtime.rs"]
pub(crate) mod factory_stored_judge_runtime;
#[path = "factory-tenant-model-fallback.rs"]
mod factory_tenant_model_fallback;
use scarlett_runtime::run_start::checkout as factory_turn_checkout;
#[path = "factory-turn-repository.rs"]
mod factory_turn_repository;
#[path = "factory-turn-review.rs"]
mod factory_turn_review;
#[path = "factory-web-jira-routes.rs"]
mod factory_web_jira_routes;
#[path = "factory-web-provider-key.rs"]
mod factory_web_provider_key;
#[path = "factory-web-voice.rs"]
pub(crate) mod factory_web_voice;
#[path = "factory-webhooks.rs"]
mod factory_webhooks;
pub(crate) use factory_webhooks::{run_github_backlog, run_gitlab_backlog, run_notifications};
#[path = "factory-review-comments.rs"]
mod factory_review_comments;
pub(crate) use factory_review_comments::run as run_review_comments;
#[path = "factory-work-item-card-update.rs"]
mod factory_work_item_card_update;
#[path = "factory-work-item-create-route.rs"]
mod factory_work_item_create_route;
#[path = "factory-work-item-create-source.rs"]
mod factory_work_item_create_source;
#[path = "factory-work-item-create-store.rs"]
mod factory_work_item_create_store;
#[path = "factory-work-item-delete.rs"]
mod factory_work_item_delete;
#[path = "factory-work-item-delete-store.rs"]
mod factory_work_item_delete_store;
#[path = "factory-work-item-parent.rs"]
mod factory_work_item_parent;
#[path = "factory-work-item-patch-input.rs"]
mod factory_work_item_patch_input;
#[path = "factory-work-item-patch-route.rs"]
mod factory_work_item_patch_route;
#[path = "factory-work-item-patch-source.rs"]
mod factory_work_item_patch_source;
#[path = "factory-work-item-patch-store.rs"]
mod factory_work_item_patch_store;
#[path = "factory-work-item-reads.rs"]
mod factory_work_item_reads;
#[path = "factory-work-item-split-migration.rs"]
mod factory_work_item_split_migration;
#[path = "factory-work-item-split-pass.rs"]
mod factory_work_item_split_pass;
pub(crate) use factory_intake_sources::run_boot_source_migrations;
pub(crate) use factory_metrics_storage::SplitWindow;
pub(crate) use factory_session_thread_move::migrate_sessions;
pub(crate) use factory_work_item_split_pass::complete_older_split;
#[path = "factory-work-item-starters.rs"]
mod factory_work_item_starters;
#[path = "factory-work-item-transition.rs"]
mod factory_work_item_transition;
#[path = "factory-work-item-transition-store.rs"]
mod factory_work_item_transition_store;

#[path = "factory-work-item-working-pr.rs"]
mod factory_work_item_working_pr;
#[path = "factory-workspace-fs.rs"]
mod factory_workspace_fs;
#[path = "github-collaborator.rs"]
pub(crate) mod github_collaborator;
#[path = "github-intake-ports.rs"]
pub(crate) mod github_intake_ports;
#[path = "factory-gitlab.rs"]
pub(crate) mod gitlab;

use std::borrow::Cow;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use scarlett_core::contracts::factory_dispatch_policy::DispatchLimits;
use scarlett_runtime::dispatcher::slots::SlotsLedger;
use serde_json::Value;
use sqlx::PgPool;

use crate::original::Original;
pub(crate) fn should_serve_vite_html_fallback(
    method: &axum::http::Method,
    path: &str,
    request_headers: &HeaderMap,
) -> bool {
    factory_route_registry::should_serve_vite_html_fallback(method, path, request_headers)
}
pub(crate) fn should_serve_vite_html_fallback_mcp_disabled(
    method: &axum::http::Method,
    path: &str,
    request_headers: &HeaderMap,
) -> bool {
    factory_route_registry::should_serve_vite_html_fallback_mcp_disabled(
        method,
        path,
        request_headers,
    )
}

pub(crate) use factory_catalog_routes::CustomProviders;
pub(crate) use factory_feed_events::Feed;
pub(crate) use factory_health::add_cors;
pub(crate) use factory_intake_route_again::Wake as RouteAgainWake;
pub(crate) use factory_router::router;
pub(crate) use factory_scarlett_api_background_tasks::BackgroundTaskReads;

#[cfg(test)]
pub(crate) fn test_app(storage: ProjectReads) -> axum::Router {
    let runtime = DispatchRuntime::new(storage.pool.clone(), tokio::sync::watch::channel(false).1);
    router(
        storage,
        Default::default(),
        Default::default(),
        Original::Disabled,
        runtime,
    )
    .layer(axum::middleware::from_fn(
        async |mut request: axum::extract::Request, next: axum::middleware::Next| {
            if parity::mastra::stored_scope::StoredScope::of(request.extensions()).is_none() {
                let project = request
                    .headers()
                    .get("x-scarlett-project")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| uuid::Uuid::parse_str(value).ok());
                let (org, user, project) = match project {
                    Some(project) => ("local", "local", project),
                    None => (
                        parity::mastra::stored_scope::test_support::ORG,
                        crate::units::factory_request_auth::LOCAL_USER_ID,
                        parity::mastra::stored_scope::test_support::PROJECT,
                    ),
                };
                request
                    .extensions_mut()
                    .insert(parity::mastra::stored_scope::StoredScope::new(
                        org, project, user,
                    ));
            }
            next.run(request).await
        },
    ))
    .layer(axum::middleware::map_request(loopback_peer))
}

#[cfg(test)]
pub(crate) async fn loopback_peer(mut request: Request) -> Request {
    use crate::connection_metadata::ConnectionMetadata;
    if request.extensions().get::<ConnectionMetadata>().is_none() {
        request.extensions_mut().insert(ConnectionMetadata::new(
            ([127, 0, 0, 1], 12345).into(),
            ([127, 0, 0, 1], 4111).into(),
        ));
    }
    request
}
pub(crate) fn native_request_gate(request: &Request) -> Option<Response> {
    factory_request_gate::response(request)
}
pub(crate) fn login_redirect(request: &Request) -> Option<Response> {
    factory_request_gate::login_redirect(request)
}

#[derive(Clone)]
struct RawTarget(axum::http::Uri);

pub(crate) fn raw_uri(request: &Request) -> &axum::http::Uri {
    request
        .extensions()
        .get::<RawTarget>()
        .map_or(request.uri(), |raw| &raw.0)
}

fn whatwg_path(raw: &str) -> Option<String> {
    let mut url = url::Url::parse("http://localhost").ok()?;
    url.set_path(raw);
    Some(url.path().to_owned())
}

pub(crate) fn route_on_hono_path<B>(mut request: axum::http::Request<B>) -> axum::http::Request<B> {
    let raw = request.uri().clone();
    let Some(normalized) = whatwg_path(raw.path()) else {
        return request;
    };
    let routed = factory_scarlett_api_stored_agents::hono_routed_path(&normalized);
    if routed == raw.path() {
        return request;
    }
    let path_and_query = match raw.query() {
        Some(query) => format!("{routed}?{query}"),
        None => routed,
    };
    let Ok(path_and_query) = axum::http::uri::PathAndQuery::from_maybe_shared(path_and_query)
    else {
        return request;
    };
    let mut parts = raw.clone().into_parts();
    parts.path_and_query = Some(path_and_query);
    let Ok(uri) = axum::http::Uri::from_parts(parts) else {
        return request;
    };
    request.extensions_mut().insert(RawTarget(raw));
    *request.uri_mut() = uri;
    request
}

pub(crate) use factory_dispatch_runtime::Runtime as DispatchRuntime;
pub(crate) use factory_gitlab_oauth::load_access_token as load_gitlab_oauth_access_token;
pub(crate) use factory_intake_registry::preload as preload_boards;
pub(crate) use factory_integration_readiness::IntegrationReadiness;
pub(crate) use factory_sandbox_env_input::SecretKey as SandboxEnvKey;

#[path = "factory-builtin-mcp.rs"]
pub(crate) mod builtin_mcp;
#[path = "fabro/sandboxes.rs"]
pub(crate) mod fabro_sandboxes;
#[path = "fabro/sandboxes-production.rs"]
pub(crate) mod fabro_sandboxes_production;
#[path = "fabro/sandboxes-cleanup.rs"]
pub(crate) mod fabro_sandboxes_cleanup;
#[path = "fabro/sandboxes-driver.rs"]
pub(crate) mod fabro_sandboxes_driver;
#[path = "fabro/sandboxes-launch.rs"]
pub(crate) mod fabro_sandboxes_launch;
#[path = "fabro/sandboxes-trusted-worker.rs"]
pub(crate) mod fabro_sandboxes_trusted_worker;
#[path = "fabro/sandboxes-provision.rs"]
pub(crate) mod fabro_sandboxes_provision;
#[path = "fabro/sandboxes-remote.rs"]
pub(crate) mod fabro_sandboxes_remote;
#[cfg(test)]
#[path = "fabro/sandboxes-tests.rs"]
mod fabro_sandboxes_tests;
#[path = "factory-mcp-metadata.rs"]
pub(crate) mod mcp_metadata;
#[cfg(test)]
#[path = "fabro/sandboxes-provision-migration-tests.rs"]
mod fabro_sandboxes_provision_migration_tests;

#[derive(Clone)]
pub struct ProjectReads {
    pub pool: PgPool,
    pub run_identity: Option<Arc<crate::run_identity::RunIdentity>>,
    pub fleet_config: Option<Arc<scarlett_runtime::fleet_config::FleetConfig>>,
    pub sessions: Arc<scarlett_runtime::session_runtime::SessionRegistry>,
    pub integrations: &'static [&'static str],
    pub session_repository_registered: bool,
    pub version_control_configured: bool,
    #[cfg(target_os = "linux")]
    pub(crate) session_workspace_map: Option<Arc<factory_session_workspace::Mappings>>,
    pub native_features: bool,
    pub(crate) mcp_configuration: Option<Arc<mcp_metadata::Configuration>>,
    pub github_configured: bool,
    pub dispatch_enabled: bool,
    pub sandbox_env_key: SandboxEnvKey,
    pub cold_model_catalog: bool,
    pub bm25_search: bool,
    pub(crate) catalog_state: crate::catalog_environment::CatalogState,
    pub provider_check_client: reqwest::Client,
    pub(crate) gitlab: Option<Arc<gitlab::DirectGitLab>>,
    pub github_webhook_secret: String,
    pub(crate) github_app: Option<Arc<github_collaborator::GithubAppAuth>>,
    pub(crate) github_token: Option<Arc<github_collaborator::GithubTokenAuth>>,
    pub(crate) review_group: Option<String>,
    pub gitlab_webhook_secret: String,
    pub(crate) integrations_readiness: Arc<IntegrationReadiness>,
    pub run_slots: SlotsLedger,
    pub dispatch_limits: DispatchLimits,
    pub dispatch_pause: scarlett_runtime::dispatcher::pause::DispatchPause,
    pub vector_store: Option<Arc<factory_scarlett_api_vector_pg::VectorPgStore>>,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only tests observe the legacy copy window")
    )]
    pub(crate) split_window: SplitWindow,
}

#[derive(serde::Deserialize)]
struct BoardPath {
    id: String,
    board_key: Option<String>,
}

fn local_auth_host(request: &Request) -> bool {
    request
        .extensions()
        .get::<parity::principal::ApiPrincipal>()
        .is_some()
        || crate::connection_metadata::local_operator(request)
            && factory_request_gate::local_host(request)
}

fn plain_loopback_request(request: &Request) -> bool {
    if request
        .extensions()
        .get::<parity::principal::ApiPrincipal>()
        .is_some()
    {
        return true;
    }
    let path = request.uri().path();
    matches!(path, "/web/config/features" | "/web/linear/status")
        || crate::connection_metadata::local_operator(request)
            && factory_request_gate::local_request(request)
        || factory_request_gate::local_browser_read(request)
}

fn local_mutation_request(request: &Request) -> bool {
    request
        .extensions()
        .get::<parity::principal::ApiPrincipal>()
        .is_some()
        || crate::connection_metadata::local_operator(request)
            && factory_request_gate::local_request(request)
}
fn native_json(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut response = (status, axum::Json(body)).into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn native_raw_json(
    status: StatusCode,
    body: impl Into<axum::body::Body>,
    headers: &HeaderMap,
) -> Response {
    let body = body.into();
    let mut response = (status, [(header::CONTENT_TYPE, "application/json")], body).into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn query_bytes(request: &Request) -> Option<&[u8]> {
    let query = request.uri().query().unwrap_or_default().as_bytes();
    (!query.iter().enumerate().any(|(i, byte)| {
        *byte == b'%'
            && !query
                .get(i + 1..i + 3)
                .is_some_and(|bytes| bytes.iter().all(u8::is_ascii_hexdigit))
    }))
    .then_some(query)
}

type QueryPairs<'a> = Vec<(Cow<'a, str>, Cow<'a, str>)>;

fn query_pairs(request: &Request) -> Option<QueryPairs<'_>> {
    Some(form_urlencoded::parse(query_bytes(request)?).collect())
}

fn hono_query_pairs(request: &Request) -> QueryPairs<'_> {
    factory_hono_query::pairs(request.uri().query())
}

pub(super) fn query_pairs_lenient(request: &Request) -> QueryPairs<'_> {
    query_components(request)
        .map(|(key, value)| (qs_decode(key), qs_decode(value)))
        .collect()
}

fn query_components(request: &Request) -> impl Iterator<Item = (&str, &str)> {
    request
        .uri()
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| part.split_once('=').unwrap_or((part, "")))
}

fn hono_decode_component(raw: &str) -> Cow<'_, str> {
    let decoded = decode_uri_component(raw);
    if matches!(decoded, Cow::Owned(_)) || !raw.contains('%') {
        return decoded;
    }
    let bytes = raw.as_bytes();
    let mut result = None;
    let mut copied = 0;
    let mut cursor = 0;
    while let Some(offset) = raw[cursor..].find('%') {
        let start = cursor + offset;
        cursor = start;
        while valid_percent_escape(bytes, cursor) {
            cursor += 3;
        }
        if cursor == start {
            cursor += 1;
        } else if let Cow::Owned(run) = decode_uri_component(&raw[start..cursor]) {
            let output = result.get_or_insert_with(|| String::with_capacity(raw.len()));
            output.push_str(&raw[copied..start]);
            output.push_str(&run);
            copied = cursor;
        }
    }
    if let Some(mut output) = result {
        output.push_str(&raw[copied..]);
        Cow::Owned(output)
    } else {
        decoded
    }
}

fn valid_percent_escape(bytes: &[u8], index: usize) -> bool {
    bytes.get(index) == Some(&b'%')
        && bytes
            .get(index + 1..index + 3)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
}

fn qs_decode(raw: &str) -> Cow<'_, str> {
    if raw.contains('+') {
        Cow::Owned(decode_uri_component(&raw.replace('+', " ")).into_owned())
    } else {
        decode_uri_component(raw)
    }
}

fn decode_uri_component(raw: &str) -> Cow<'_, str> {
    if !raw.contains('%') {
        return Cow::Borrowed(raw);
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let digits = bytes.get(index + 1..index + 3);
            let Some(digits) = digits.filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
            else {
                return Cow::Borrowed(raw);
            };
            let text = std::str::from_utf8(digits).unwrap_or_default();
            out.push(u8::from_str_radix(text, 16).unwrap_or_default());
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    match String::from_utf8(out) {
        Ok(decoded) => Cow::Owned(decoded),
        Err(_) => Cow::Borrowed(raw),
    }
}

pub(crate) mod original {
    use std::convert::Infallible;

    #[derive(Clone)]
    pub enum Original {
        Comparison(Infallible),
        Disabled,
    }
}
