//! Native tool-invocation boundary of the Mastra Factory runtime: the pure decisions behind
//! the Factory tool registry (shell reading, permission grants, phase-run decisions, side
//! session summaries, review verdict gates and environment repository selection).

pub mod environment_repository;
pub mod js_text;
pub mod live_model;
pub mod local_catalog;
pub mod locale_order;
pub mod model_catalog;
pub mod model_reasoning;
pub mod phase_runner;
pub mod provider_ids;
pub mod review_verdict;
pub mod session_switch;
pub mod session_tools;
pub mod shell_commands;
pub mod side_sessions;
pub mod store_error;
pub mod tool_permissions;
