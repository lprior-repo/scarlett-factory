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
#[path = "../agents/processor-registry.rs"]
mod processor_registry;
#[path = "../schedules/background-tasks.rs"]
pub(crate) mod background_tasks;
#[path = "../run_api/definitions.rs"]
pub mod run_api_definitions;
#[cfg(test)]
#[path = "mounted-contracts.rs"]
mod mounted_contracts;
#[path = "../identity/auth.rs"]
mod auth;
#[path = "../memory/conversations.rs"]
mod conversations;
#[cfg(test)]
#[path = "../memory/conversations-mounted-tests.rs"]
mod conversations_mounted_tests;
#[path = "../observability/observability-analytics/mod.rs"]
mod observability_analytics;
#[path = "../contract/mod.rs"]
pub mod contract;

#[path = "../memory/responses.rs"]
mod responses;
#[cfg(test)]
#[path = "../memory/responses-mounted-tests.rs"]
mod responses_mounted_tests;

#[cfg_attr(not(test), allow(dead_code))]
#[path = "../run_api/mod.rs"]
pub(crate) mod run_api;
#[path = "api-reference.rs"]
mod api_reference;
#[path = "api-root.rs"]
mod api_root;
#[path = "../identity/public-origin.rs"]
mod public_origin;

#[path = "../agents/agent-skills.rs"]
mod agent_skills;
#[path = "../attention/attention-bulk.rs"]
mod attention_bulk;
#[path = "../attention/attention-cursor.rs"]
mod attention_cursor;
#[path = "../attention/attention-list.rs"]
mod attention_list;
#[path = "../attention/attention-page.rs"]
mod attention_page;
#[path = "../attention/attention-query.rs"]
mod attention_query;
#[path = "../attention/attention-receipts.rs"]
mod attention_receipts;
#[path = "../audit/audit-read.rs"]
mod audit_read;
#[path = "../audit/audit-write.rs"]
mod audit_write;

#[path = "../automations/automation-runs.rs"]
mod automation_runs;
#[path = "../board/board-compile-errors.rs"]
mod board_compile_errors;
#[path = "../board/board-create.rs"]
mod board_create;
#[path = "../board/board-cursors.rs"]
mod board_cursors;
#[path = "../board/board-delete.rs"]
mod board_delete;
#[path = "../board/board-phase-related.rs"]
mod board_phase_related;
#[path = "../board/board-phases.rs"]
mod board_phases;
#[path = "../board/board-reads.rs"]
mod board_reads;
#[path = "../board/board-replace.rs"]
mod board_replace;
#[path = "../board/board-routes.rs"]
mod board_routes;
#[path = "../board/board-shape-issues.rs"]
mod board_shape_issues;

#[path = "../source_control/build-history.rs"]
mod build_history;
#[path = "../board/card-activity-read.rs"]
mod card_activity_read;

#[path = "../board/card-search.rs"]
mod card_search;
#[path = "../models/catalog-custom-reads.rs"]
mod catalog_custom_reads;
#[path = "../models/catalog-routes.rs"]
mod catalog_routes;
#[path = "../models/custom-provider-readiness.rs"]
pub(crate) mod custom_provider_readiness;
#[path = "../models/custom-providers.rs"]
mod custom_providers;
#[path = "../decisions/clarity.rs"]
mod clarity;
#[path = "../decisions/decision-actions.rs"]
mod decision_actions;
#[path = "../decisions/decision-attention.rs"]
mod decision_attention;
#[path = "../decisions/decision-attention-sql.rs"]
mod decision_attention_sql;
#[path = "../decisions/decision-kickoff.rs"]
mod decision_kickoff;
#[path = "../decisions/decision-list.rs"]
mod decision_list;
#[path = "../decisions/decision-query.rs"]
mod decision_query;
#[path = "../decisions/decision-retry.rs"]
mod decision_retry;
#[path = "../dispatch/manual-run-consent.rs"]
mod manual_run_consent;

#[path = "../dispatch/dispatch-runtime.rs"]
mod dispatch_runtime;
#[path = "../dispatch/dispatch-supervisor.rs"]
mod dispatch_supervisor;
#[path = "../environments/environment.rs"]
mod environment;
#[path = "../environments/environment-patch-input.rs"]
mod environment_patch_input;
#[path = "../environments/environment-patch-repositories.rs"]
mod environment_patch_repositories;
#[path = "../environments/environment-patch-route.rs"]
mod environment_patch_route;
#[path = "../integrations/features.rs"]
mod features;
#[path = "../board/feed-events.rs"]
mod feed_events;
#[path = "../board/filter-options.rs"]
mod filter_options;
#[cfg(test)]
#[path = "../fleet/fleet-mounted-tests.rs"]
mod fleet_mounted_tests;
#[path = "../fleet/fleet-status.rs"]
mod fleet_status;
#[path = "../github/github-pat.rs"]
mod github_pat;
#[path = "../gitlab/gitlab-project-identity-store.rs"]
mod factory_gitlab_identity_store;
#[path = "health.rs"]
mod health;

#[path = "http-snapshot.rs"]
mod http_snapshot;

#[path = "json-schema.rs"]
mod json_schema;

#[path = "../intake/intake-bootstrap.rs"]
mod intake_bootstrap;
#[path = "../intake/intake-catalog.rs"]
mod intake_catalog;
#[path = "../intake/intake-config.rs"]
mod intake_config;
#[path = "../intake/intake-dry-run.rs"]
mod intake_dry_run;
#[path = "../intake/intake-dry-sample.rs"]
mod intake_dry_sample;

#[path = "../intake/intake-history-routes.rs"]
mod intake_history_routes;
#[path = "../intake/intake-init.rs"]
pub(crate) mod intake_init;
#[path = "../intake/intake-mutation-route.rs"]
mod intake_mutation_route;

#[path = "../intake/intake-order-routes.rs"]
mod intake_order_routes;
#[path = "../intake/intake-order-store.rs"]
mod intake_order_store;
#[path = "../intake/intake-reads.rs"]
mod intake_reads;
#[path = "../intake/intake-registry.rs"]
mod intake_registry;
#[path = "../intake/intake-reroute-store.rs"]
mod intake_reroute_store;
#[path = "../intake/intake-route-again.rs"]
mod intake_route_again;
#[path = "../intake/intake-route-again-arrival.rs"]
mod intake_route_again_arrival;
#[path = "../intake/intake-route-again-file.rs"]
mod intake_route_again_file;
#[path = "../intake/intake-route-again-queue.rs"]
mod intake_route_again_queue;
#[path = "../intake/intake-route-again-worker.rs"]
mod intake_route_again_worker;
#[path = "../intake/intake-route-edit.rs"]
mod intake_route_edit;
#[path = "../intake/intake-route-edit-input.rs"]
mod intake_route_edit_input;
#[path = "../intake/intake-route-reorder.rs"]
mod intake_route_reorder;
#[path = "../intake/intake-rules.rs"]
mod intake_rules;
#[path = "../intake/intake-sample.rs"]
mod intake_sample;
#[path = "../intake/intake-sources.rs"]
pub(crate) mod intake_sources;
#[path = "../intake/intake-test.rs"]
mod intake_test;
#[path = "../intake/intake-test-history.rs"]
mod intake_test_history;
#[path = "../intake/intake-test-item.rs"]
mod intake_test_item;
#[path = "../intake/intake-test-move.rs"]
mod intake_test_move;
#[path = "../integrations/integration-readiness.rs"]
mod integration_readiness;

use scarlett_core::domain::js_text as factory_js_text;
#[path = "../browser/browser.rs"]
pub(crate) mod browser;
#[path = "../agents/agent-knowledge-context.rs"]
mod agent_knowledge_context;
#[path = "../knowledge/knowledge-binding.rs"]
pub(in crate::units) mod knowledge_binding;
#[path = "../knowledge/knowledge-tools/mod.rs"]
pub(in crate::units) mod factory_knowledge_tools;
#[cfg(test)]
#[path = "../knowledge/knowledge-tools-tests.rs"]
mod knowledge_tools_tests;
#[cfg(test)]
#[path = "../agents/agent-knowledge-context-tests.rs"]
mod agent_knowledge_context_tests;
#[cfg(test)]
#[path = "../knowledge/knowledge-binding-tests.rs"]
mod knowledge_binding_tests;
#[path = "../agents/agent-lifecycle-routes.rs"]
mod agent_lifecycle_routes;
#[path = "../agents/agent-lifecycle-runtime.rs"]
pub(crate) mod agent_lifecycle_runtime;
#[path = "../agents/agent-queue-input.rs"]
mod agent_queue_input;
#[cfg(test)]
#[path = "../agents/agent-queue-mounted-tests.rs"]
mod agent_queue_mounted_tests;
#[path = "../agents/agent-thread-subscription.rs"]
mod agent_thread_subscription;
#[cfg(test)]
pub(crate) use agent_queue_mounted_tests::Loopback as FleetLoopback;
#[path = "../dispatch/manual-run-preflight.rs"]
mod manual_run_preflight;
#[path = "../dispatch/manual-run-start.rs"]
pub(crate) mod manual_run_start;
#[path = "../agents/agent-controller.rs"]
mod agent_controller;
#[path = "../agents/agent-generate.rs"]
pub(crate) mod agent_generate;
#[path = "../agents/agent-subscribe.rs"]
mod agent_subscribe;
#[path = "../agents/agents.rs"]
mod agents;
#[path = "../schedules/background-tasks-api.rs"]
mod background_tasks_api;
#[path = "../agent_builder/builder.rs"]
mod builder;
#[path = "../evaluations/datasets.rs"]
pub(crate) mod datasets;
pub(crate) use datasets::managed::ManagedDatasetRuntime;
pub(crate) use datasets::targeted_scoring::ScoringRuntime;
#[path = "../observability/observability-trace-aggregate.rs"]
mod observability_trace_aggregate;
#[path = "gate.rs"]
pub(crate) mod gate;
#[path = "../knowledge/knowledge.rs"]
mod knowledge;
#[cfg(test)]
#[path = "../knowledge/knowledge-tests.rs"]
mod knowledge_tests;
#[path = "../observability/logs.rs"]
mod logs;
#[path = "../mcp/mcp.rs"]
mod mcp;
#[path = "../memory/memory.rs"]
mod memory;
#[path = "../memory/memory-catalogue.rs"]
mod memory_catalogue;
#[path = "../observability/observability.rs"]
mod observability;
#[path = "../observability/observability-span-query.rs"]
mod observability_span_query;
#[cfg(test)]
#[path = "../observability/observability-span-query-tests.rs"]
mod observability_span_query_tests;
#[path = "../models/providers.rs"]
mod providers;
#[path = "../schedules/schedules.rs"]
mod schedules;
#[path = "../observability/observability-date-input.rs"]
mod observability_date_input;
#[path = "../observability/observability-discovery.rs"]
mod observability_discovery;
#[path = "../observability/observability-events.rs"]
mod observability_events;
#[path = "../observability/observability-feedback-breakdown.rs"]
mod observability_feedback_breakdown;
#[cfg(test)]
#[path = "../observability/observability-feedback-breakdown-tests.rs"]
mod observability_feedback_breakdown_tests;
#[path = "../observability/observability-feedback-percentiles.rs"]
mod observability_feedback_percentiles;
#[cfg(test)]
#[path = "../observability/observability-feedback-percentiles-tests.rs"]
mod observability_feedback_percentiles_tests;
#[path = "../observability/observability-feedback-review.rs"]
mod observability_feedback_review;
#[path = "../observability/observability-feedback-timeseries.rs"]
mod observability_feedback_timeseries;
#[cfg(test)]
#[path = "../observability/observability-feedback-timeseries-tests.rs"]
mod observability_feedback_timeseries_tests;
#[path = "../observability/observability-metric-breakdown.rs"]
mod observability_metric_breakdown;
#[cfg(test)]
#[path = "../observability/observability-metric-breakdown-tests.rs"]
mod observability_metric_breakdown_tests;
#[path = "../observability/observability-metric-percentiles.rs"]
mod observability_metric_percentiles;
#[cfg(test)]
#[path = "../observability/observability-metric-percentiles-tests.rs"]
mod observability_metric_percentiles_tests;
#[path = "../observability/observability-metric-timeseries.rs"]
mod observability_metric_timeseries;
#[cfg(test)]
#[path = "../observability/observability-metric-timeseries-tests.rs"]
mod observability_metric_timeseries_tests;
#[path = "../observability/observability-numeric-aggregate.rs"]
mod observability_numeric_aggregate;
#[path = "../observability/observability-numeric-aggregate-query.rs"]
mod observability_numeric_aggregate_query;
#[cfg(test)]
#[path = "../observability/observability-project-tests.rs"]
mod observability_project_tests;
#[path = "../observability/observability-range.rs"]
mod observability_range;
#[path = "../observability/observability-scope.rs"]
pub(crate) mod observability_scope;
#[path = "../observability/observability-score-aggregate.rs"]
mod observability_score_aggregate;
#[cfg(test)]
#[path = "../observability/observability-score-aggregate-tests.rs"]
mod observability_score_aggregate_tests;
#[path = "../observability/observability-score-breakdown.rs"]
mod observability_score_breakdown;
#[cfg(test)]
#[path = "../observability/observability-score-breakdown-tests.rs"]
mod observability_score_breakdown_tests;
#[path = "../observability/observability-score-filters.rs"]
mod observability_score_filters;
#[path = "../observability/observability-score-percentiles.rs"]
mod observability_score_percentiles;
#[cfg(test)]
#[path = "../observability/observability-score-percentiles-tests.rs"]
mod observability_score_percentiles_tests;
#[path = "../observability/observability-score-timeseries.rs"]
mod observability_score_timeseries;
#[cfg(test)]
#[path = "../observability/observability-score-timeseries-tests.rs"]
mod observability_score_timeseries_tests;
#[path = "../observability/observability-signal-delete.rs"]
mod observability_signal_delete;
#[path = "../observability/observability-signal-delta.rs"]
mod observability_signal_delta;
#[path = "../observability/observability-signal-write.rs"]
mod observability_signal_write;
#[path = "../observability/observability-span-aggregate.rs"]
mod observability_span_aggregate;
#[path = "../observability/observability-store.rs"]
pub(crate) mod observability_store;
#[path = "../observability/observability-thread-query.rs"]
mod observability_thread_query;
#[path = "../observability/observability-trace-delete.rs"]
mod observability_trace_delete;
#[path = "../observability/observability-trace-field-discovery.rs"]
mod observability_trace_field_discovery;
#[path = "../observability/observability-trace-query.rs"]
mod observability_trace_query;
#[path = "../observability/observability-trace-score.rs"]
pub(crate) mod observability_trace_score;
#[path = "../observability/observability-traces.rs"]
mod observability_traces;
#[cfg(test)]
#[path = "../observability/observability-traces-contract-tests.rs"]
mod observability_traces_contract_tests;
pub(crate) use schedules::{SCHEDULE_DRAIN_BUDGET, ScheduleDispatch, run_schedules_contract};

pub(crate) async fn run_workflow_recovery(
    storage: ProjectReads,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    workflows::dynamic::recovery::supervise(storage, stop).await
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
    agent_generate::run_queue_recovery(storage, stop).await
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
#[path = "../evaluations/scores.rs"]
mod scores;

#[path = "../stored_resources/stored-agents.rs"]
pub(crate) mod stored_agents;
#[path = "../stored_resources/stored-extra.rs"]
mod stored_extra;
#[path = "../stored_resources/stored-resources.rs"]
pub(crate) mod stored_resources;
#[path = "../vectors/vector.rs"]
mod vector;
#[path = "../vectors/vector-pg.rs"]
pub mod vector_pg;
#[cfg(test)]
#[path = "../vectors/vector-pg-tests.rs"]
mod vector_pg_tests;
#[path = "../workflows/workflow-resume.rs"]
mod workflow_resume;
#[path = "../workflows/workflow-stream.rs"]
mod workflow_stream;
#[path = "../workflows/workflows.rs"]
mod workflows;
pub(crate) const WORKFLOW_PROCESSORS: [(&str, &[&str]); 2] =
    workflows::PROCESSORS;
#[path = "../workspaces/workspaces.rs"]
mod workspaces;
#[path = "../models/scarlett-model-dispatch.rs"]
mod scarlett_model_dispatch;
#[path = "../tasks/scarlett-task-ids.rs"]
mod scarlett_task_ids;
#[path = "../tasks/scarlett-task-list.rs"]
mod scarlett_task_list;
#[path = "../tasks/scarlett-task-state.rs"]
mod scarlett_task_state;
#[path = "../tasks/scarlett-task-store.rs"]
mod scarlett_task_store;
#[path = "../tasks/scarlett-task-tools.rs"]
mod scarlett_task_tools;
#[path = "../tasks/scarlett-tool-input.rs"]
mod scarlett_tool_input;
#[path = "../workflows/workflow-dynamic-invoke.rs"]
mod workflow_dynamic_invoke;
#[path = "../workflows/workflow-live-catalog.rs"]
mod workflow_live_catalog;

#[path = "../cost/cost-reads.rs"]
mod cost_reads;
#[path = "../board/goals-route.rs"]
mod goals_route;
#[path = "../observability/metrics-route.rs"]
mod metrics_route;
#[path = "../observability/metrics-storage.rs"]
mod metrics_storage;
#[path = "../models/model-catalog.rs"]
mod model_catalog;
#[path = "../models/model-chat-route.rs"]
mod model_chat_route;
#[path = "../models/model-credential-readiness.rs"]
pub(crate) mod model_credential_readiness;
#[path = "../models/model-credential-reads.rs"]
mod model_credential_reads;
#[path = "../models/model-credential-write.rs"]
mod model_credential_write;
#[path = "../models/model-pack-input.rs"]
mod model_pack_input;
#[path = "../models/model-preferences.rs"]
pub(crate) mod model_preferences;
#[path = "../models/model-projection.rs"]
mod model_projection;
#[path = "../models/model-reasoning.rs"]
mod model_reasoning;
#[cfg(test)]
#[path = "../models/model-selection.rs"]
mod model_selection;
#[path = "../models/models-route.rs"]
mod models_route;

#[path = "../gitlab/gitlab-oauth.rs"]
mod gitlab_oauth;
#[path = "../identity/oauth-device.rs"]
mod oauth_device;
#[path = "../identity/oauth-device-copilot.rs"]
mod oauth_device_copilot;
#[path = "../identity/oauth-device-openai.rs"]
mod oauth_device_openai;
#[path = "../identity/oauth-device-xai.rs"]
mod oauth_device_xai;
#[path = "../identity/oauth-random.rs"]
mod oauth_random;
#[cfg(test)]
#[path = "../identity/oauth-refresh.rs"]
mod oauth_refresh;
#[path = "../identity/oauth-routes.rs"]
mod oauth_routes;

#[path = "../memory/om-observe-attachments.rs"]
mod om_observe_attachments;
#[path = "../board/parked-approval.rs"]
mod parked_approval;
#[path = "../models/personal-models.rs"]
mod personal_models;
#[path = "../projects/project-create.rs"]
mod project_create;
#[path = "../projects/project-delete.rs"]
mod project_delete;
#[cfg(test)]
#[path = "../projects/project-delete-tests.rs"]
mod project_delete_tests;
#[path = "../projects/project-patch.rs"]
pub(crate) mod project_patch;
#[path = "../projects/project-source-control-routes.rs"]
mod project_source_control_routes;
#[path = "../projects/projects.rs"]
pub(crate) mod projects;
#[path = "../models/provider-config.rs"]
mod provider_config;
#[path = "../models/provider-listing.rs"]
mod provider_listing;
#[path = "../dispatch/queue-health.rs"]
mod queue_health;
#[path = "../identity/request-auth.rs"]
pub(crate) mod request_auth;
#[path = "../identity/request-gate.rs"]
mod request_gate;
#[path = "../dispatch/route-dispatch-supervisor.rs"]
mod route_dispatch_supervisor;
#[path = "route-registry-api.rs"]
mod route_registry_api;
#[path = "router.rs"]
pub(crate) mod router;
#[path = "../source_control/publication-receipt.rs"]
mod publication_receipt;
#[path = "../dispatch/run-outcome.rs"]
mod run_outcome;
#[path = "../dispatch/run-queue.rs"]
mod run_queue;
#[path = "../dispatch/run-review-scope.rs"]
mod run_review_scope;

#[path = "../environments/sandbox-env-input.rs"]
mod sandbox_env_input;
#[path = "../environments/sandbox-env-read.rs"]
mod sandbox_env_read;
#[path = "../environments/sandbox-env-routes.rs"]
mod sandbox_env_routes;
#[path = "../environments/sandbox-env-store.rs"]
mod sandbox_env_store;

#[path = "../sessions/session-model-policy.rs"]
mod session_model_policy;
#[path = "../sessions/session-mutations.rs"]
mod session_mutations;
#[path = "../sessions/session-reads.rs"]
mod session_reads;
#[path = "../sessions/session-reads-project.rs"]
mod session_reads_project;
#[path = "../sessions/session-repository.rs"]
mod session_repository;
#[path = "../work_items/rust-gates.rs"]
mod rust_gates;
#[path = "../sessions/session-rows.rs"]
mod session_rows;
#[path = "../sessions/session-thread-move.rs"]
mod session_thread_move;
#[path = "../sessions/session-title.rs"]
mod session_title;
#[path = "../sessions/session-title-generate.rs"]
mod session_title_generate;

#[cfg(target_os = "linux")]
#[path = "../sessions/session-workspace.rs"]
pub(crate) mod session_workspace;
#[path = "../skills/skill-catalog.rs"]
mod skill_catalog;
#[path = "../skills/skill-originals.rs"]
mod skill_originals;
#[path = "../skills/skill-overrides-read.rs"]
mod skill_overrides_read;

#[path = "../skills/skill-write-routes.rs"]
mod skill_write_routes;
#[path = "../skills/skill-write-validation.rs"]
mod skill_write_validation;
#[path = "../skills/skill-yaml.rs"]
mod skill_yaml;
#[path = "../source_control/source-control-connection-create.rs"]
mod source_control_connection_create;
#[path = "../source_control/source-control-reads.rs"]
mod source_control_reads;
#[path = "../source_control/source-control-session-create.rs"]
mod source_control_session_create;
#[path = "../source_control/source-control-sessions.rs"]
mod source_control_sessions;

#[path = "../source_control/source-control-settings-write-route.rs"]
mod source_control_settings_write_route;
#[path = "../board/stage-message.rs"]
mod stage_message;
#[path = "../board/starter-counts.rs"]
mod starter_counts;
#[path = "../board/status-voice.rs"]
pub(crate) mod status_voice;
#[path = "../evaluations/stored-judge-runtime.rs"]
pub(crate) mod stored_judge_runtime;
#[path = "../models/tenant-model-fallback.rs"]
mod tenant_model_fallback;
use scarlett_runtime::run_start::checkout as factory_turn_checkout;
#[path = "../sessions/turn-repository.rs"]
mod turn_repository;
#[path = "../sessions/turn-review.rs"]
mod turn_review;
#[path = "web-jira-routes.rs"]
mod web_jira_routes;
#[path = "../models/web-provider-key.rs"]
mod web_provider_key;
#[path = "../voice/web-voice.rs"]
pub(crate) mod web_voice;
#[path = "../intake/webhooks.rs"]
mod webhooks;
pub(crate) use webhooks::{run_github_backlog, run_gitlab_backlog, run_notifications};
#[path = "../source_control/review-comments.rs"]
mod review_comments;
pub(crate) use review_comments::run as run_review_comments;
#[path = "../work_items/work-item-card-update.rs"]
mod work_item_card_update;
#[path = "../work_items/work-item-create-route.rs"]
mod work_item_create_route;
#[path = "../work_items/work-item-create-source.rs"]
mod work_item_create_source;
#[path = "../work_items/work-item-create-store.rs"]
mod work_item_create_store;
#[path = "../work_items/work-item-delete.rs"]
mod work_item_delete;
#[path = "../work_items/work-item-delete-store.rs"]
mod work_item_delete_store;
#[path = "../work_items/work-item-parent.rs"]
mod work_item_parent;
#[path = "../work_items/work-item-patch-input.rs"]
mod work_item_patch_input;
#[path = "../work_items/work-item-patch-route.rs"]
mod work_item_patch_route;
#[path = "../work_items/work-item-patch-source.rs"]
mod work_item_patch_source;
#[path = "../work_items/work-item-patch-store.rs"]
mod work_item_patch_store;
#[path = "../work_items/work-item-reads.rs"]
mod work_item_reads;
#[path = "../work_items/work-item-split-migration.rs"]
mod work_item_split_migration;
#[path = "../work_items/work-item-split-pass.rs"]
mod work_item_split_pass;
pub(crate) use intake_sources::run_boot_source_migrations;
pub(crate) use metrics_storage::SplitWindow;
pub(crate) use session_thread_move::migrate_sessions;
pub(crate) use work_item_split_pass::complete_older_split;
#[path = "../work_items/work-item-starters.rs"]
mod work_item_starters;
#[path = "../work_items/work-item-transition.rs"]
mod work_item_transition;
#[path = "../work_items/work-item-transition-store.rs"]
mod work_item_transition_store;

#[path = "../work_items/work-item-working-pr.rs"]
mod work_item_working_pr;
#[path = "../workspaces/workspace-fs-api.rs"]
mod workspace_fs_api;
#[path = "../github/github-collaborator.rs"]
pub(crate) mod github_collaborator;
#[path = "../github/github-intake-ports.rs"]
pub(crate) mod github_intake_ports;
#[path = "../gitlab/gitlab.rs"]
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
    route_registry_api::should_serve_vite_html_fallback(method, path, request_headers)
}
pub(crate) fn should_serve_vite_html_fallback_mcp_disabled(
    method: &axum::http::Method,
    path: &str,
    request_headers: &HeaderMap,
) -> bool {
    route_registry_api::should_serve_vite_html_fallback_mcp_disabled(
        method,
        path,
        request_headers,
    )
}

pub(crate) use catalog_routes::CustomProviders;
pub(crate) use feed_events::Feed;
pub(crate) use health::add_cors;
pub(crate) use intake_route_again::Wake as RouteAgainWake;
pub(crate) use router::router;
pub(crate) use background_tasks_api::BackgroundTaskReads;

#[cfg(test)]
pub(crate) fn test_app(storage: ProjectReads) -> axum::Router {
    let runtime = DispatchRuntime::new(storage.pool.clone(), tokio::sync::watch::channel(false).1);
    test_app_with_runtime(storage, runtime)
}

#[cfg(test)]
pub(crate) fn test_app_with_runtime(storage: ProjectReads, runtime: DispatchRuntime) -> axum::Router {
    router(
        storage,
        Default::default(),
        Default::default(),
        Original::Disabled,
        runtime,
    )
    .layer(axum::middleware::from_fn(
        async |mut request: axum::extract::Request, next: axum::middleware::Next| {
            if contract::agent_api::stored_scope::StoredScope::of(request.extensions()).is_none() {
                let project = request
                    .headers()
                    .get("x-scarlett-project")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| uuid::Uuid::parse_str(value).ok());
                let (org, user, project) = match project {
                    Some(project) => ("local", "local", project),
                    None => (
                        contract::agent_api::stored_scope::test_support::ORG,
                        crate::units::request_auth::LOCAL_USER_ID,
                        contract::agent_api::stored_scope::test_support::PROJECT,
                    ),
                };
                request
                    .extensions_mut()
                    .insert(contract::agent_api::stored_scope::StoredScope::new(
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
    request_gate::response(request)
}
pub(crate) fn login_redirect(request: &Request) -> Option<Response> {
    request_gate::login_redirect(request)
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
    let routed = stored_agents::hono_routed_path(&normalized);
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

pub(crate) use dispatch_runtime::Runtime as DispatchRuntime;
pub(crate) use intake_registry::preload as preload_boards;
pub(crate) use integration_readiness::IntegrationReadiness;
pub(crate) use sandbox_env_input::SecretKey as SandboxEnvKey;

#[path = "../mcp/builtin-mcp.rs"]
pub(crate) mod builtin_mcp;
#[path = "../run_api/sandboxes.rs"]
pub(crate) mod run_api_sandboxes;
#[path = "../run_api/sandboxes-production.rs"]
pub(crate) mod run_api_sandboxes_production;
#[path = "../run_api/sandboxes-cleanup.rs"]
pub(crate) mod run_api_sandboxes_cleanup;
#[path = "../run_api/sandboxes-driver.rs"]
pub(crate) mod run_api_sandboxes_driver;
#[path = "../run_api/sandboxes-launch.rs"]
pub(crate) mod run_api_sandboxes_launch;
#[path = "../run_api/sandboxes-trusted-worker.rs"]
pub(crate) mod run_api_sandboxes_trusted_worker;
#[path = "../run_api/sandboxes-provision.rs"]
pub(crate) mod run_api_sandboxes_provision;
#[path = "../run_api/sandboxes-remote.rs"]
pub(crate) mod run_api_sandboxes_remote;
#[cfg(test)]
#[path = "../run_api/sandboxes-tests.rs"]
mod run_api_sandboxes_tests;
#[path = "../mcp/mcp-metadata.rs"]
pub(crate) mod mcp_metadata;
#[cfg(test)]
#[path = "../run_api/sandboxes-provision-migration-tests.rs"]
mod run_api_sandboxes_provision_migration_tests;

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
    pub(crate) session_workspace_map: Option<Arc<session_workspace::Mappings>>,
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
    pub(crate) github_endpoint: crate::github_endpoint::GithubEndpoint,
    pub github_webhook_secret: String,
    pub(crate) github_app: Option<Arc<github_collaborator::GithubAppAuth>>,
    pub(crate) github_token: Option<Arc<github_collaborator::GithubTokenAuth>>,
    pub(crate) review_group: Option<String>,
    pub gitlab_webhook_secret: String,
    pub(crate) integrations_readiness: Arc<IntegrationReadiness>,
    pub run_slots: SlotsLedger,
    pub dispatch_limits: DispatchLimits,
    pub dispatch_pause: scarlett_runtime::dispatcher::pause::DispatchPause,
    pub vector_store: Option<Arc<vector_pg::VectorPgStore>>,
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
        .get::<contract::principal::ApiPrincipal>()
        .is_some()
        || crate::connection_metadata::local_operator(request)
            && request_gate::local_host(request)
}

fn plain_loopback_request(request: &Request) -> bool {
    if request
        .extensions()
        .get::<contract::principal::ApiPrincipal>()
        .is_some()
    {
        return true;
    }
    let path = request.uri().path();
    matches!(path, "/web/config/features" | "/web/linear/status")
        || crate::connection_metadata::local_operator(request)
            && request_gate::local_request(request)
        || request_gate::local_browser_read(request)
}

fn local_mutation_request(request: &Request) -> bool {
    request
        .extensions()
        .get::<contract::principal::ApiPrincipal>()
        .is_some()
        || crate::connection_metadata::local_operator(request)
            && request_gate::local_request(request)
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
