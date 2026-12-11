//! PostgreSQL persistence for Scarlett's Mastra workflow runs.

pub mod controller_turn_messages;
pub mod factory_board_workflow;
pub mod factory_dispatch_cycle;
pub mod factory_dispatch_lease_renewal;
pub mod factory_dispatch_leases;
pub mod factory_dispatch_settle;
pub mod factory_open_runs;
pub mod factory_run_bindings;
pub mod factory_run_start;
pub mod factory_tool_result_cursors;
pub mod js_json;
pub mod js_value;
mod locale_order;
pub mod mastra_memory;
pub mod memory_message_include;
pub mod memory_message_list;
pub mod memory_message_query;
pub mod memory_message_save;
pub mod memory_message_write;
pub mod memory_messages;
pub mod memory_settings;
pub mod memory_thread_list;
pub mod memory_threads;
mod om_js;
pub mod om_lifecycle;
pub mod om_lineage;
pub mod om_record;
pub mod om_run_fence;
pub mod om_swap;
mod om_swap_chunks;
mod om_swap_plan;
mod om_swap_result;
mod om_time;
pub mod source_control_session_audit;
pub mod thread_state;
pub mod thread_store;
pub mod workflow_append;
pub mod workflow_delete;
pub mod workflow_execution_lease;
pub mod workflow_full_run;
pub mod workflow_guarded_append;
pub mod workflow_header_status;
pub mod workflow_header_writes;
mod workflow_json;
pub use workflow_json::WorkflowJsonError;
pub mod workflow_legacy_results;
pub mod workflow_legacy_snapshot;
pub mod workflow_nested_recovery;
pub mod workflow_owner_leases;
pub mod workflow_run_checkpoints;
pub mod workflow_schema;
pub mod workflow_snapshot_compat;
pub mod workflow_state_compat;
pub mod workflow_state_pruning;
pub mod workflow_state_reads;
pub mod workflow_state_writes;
pub mod workflow_step_merge;
pub mod workflow_step_reads;
pub mod workflow_summary_list;
pub mod thread_session_store;
pub mod workflow_write_fence;

/// PostgreSQL representation of a stored workflow run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowStorageVersion {
    V1,
    V2,
}
