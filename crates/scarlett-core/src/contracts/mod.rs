use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

pub mod anchor_ids;
pub mod audit;
pub mod clickhouse_observability;
pub mod closing_references;
pub mod controller_catalog_cache;
pub mod durable_resume_args;
pub mod durable_tool_concurrency;
pub mod factory;
pub mod factory_board_run;
pub mod factory_contract_events;
pub mod factory_dispatch_cycle;
pub mod factory_dispatch_errors;
pub mod factory_dispatch_maintenance;
pub mod factory_dispatch_owed;
pub mod factory_dispatch_policy;
pub mod factory_dispatch_settle;
pub mod factory_dispatch_wake;
pub mod factory_dispatch_shadow;
pub mod factory_phase_outcomes;
pub mod github_pull_request_projection;

pub mod github_review_duration;
pub mod github_subscription_keys;
pub mod gitlab_agent_issue_scope;
pub mod gitlab_api_issue_normalization;
pub mod gitlab_default_rules_catalog;
pub mod gitlab_discussion_ids;
pub mod gitlab_issue_locator;
pub mod gitlab_issue_reconcile_events;
pub mod gitlab_member_selection;
pub mod gitlab_mr_reconcile_events;
pub mod gitlab_page_cursor;
pub mod gitlab_polling_events;
pub mod gitlab_reconciliation_interval;
pub mod gitlab_reference;
pub mod gitlab_review_projections;
pub mod gitlab_rules_events;
pub mod gitlab_session_merge_request;
pub mod gitlab_subscription_key;
pub mod gitlab_token_type;
mod gitlab_url;
pub mod gitlab_webhook_host;
pub mod gitlab_webhook_metadata;
pub mod gitlab_webhook_notification;
pub mod gitlab_webhook_request;
pub mod goal;
pub mod goal_verdict;
pub mod integration_reconciliation_interval;
pub mod integration_startup_summary;
pub mod js_json;
pub mod model_selection;
pub mod models_dev;
pub mod observability_model_id;
pub mod observability_span_ids;
pub mod observability_usage;
pub mod pg_observability;
pub mod provider_capability;
pub mod provider_error;
pub mod provider_merge;
pub mod provider_model_id;
pub mod provider_registry;
pub use provider_registry as provider_registry_port;
pub mod rag_prompt_format;
pub mod reasoning_identity;
pub mod registry_refresh;
pub mod sandbox_value_limits;
pub mod schema_anthropic_union;
pub mod schema_gemini_enum;
pub mod schema_gemini_nullable;
pub mod schema_gemini_refs;
pub mod schema_nullable_input;
pub mod schema_openai_match;
pub mod slack_settings_link;
pub mod stream_v4_usage;
mod utf16_json_error_position;
pub mod v8_json_diagnostic;
pub mod vector_filter;
pub mod workflow_checkpoint;
pub mod workflow_dynamic_graph;
pub mod workflow_foreach;
pub mod workflow_journal;
pub mod workflow_leaf_paths;
pub mod workflow_mapping_template;
pub mod workflow_nested_state;
pub mod workflow_projection;
pub mod workflow_recovery;
pub mod workflow_retention;
pub mod workflow_state;
pub mod workflow_steps;
pub mod workflow_stored_steps;
pub mod workflow_structure;
pub mod workflow_write_inputs;
pub mod workspace;
pub mod workspace_line_tools;
pub mod workspace_platform_options;

pub(crate) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn is_ascii_identifier(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub fn is_eu_region(region: Option<&str>) -> bool {
    region.is_some_and(|value| {
        let value = value.trim_matches(js_whitespace);
        value.eq_ignore_ascii_case("ams")
            || value.eq_ignore_ascii_case("eu")
            || value
                .get(..7)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("europe-"))
    })
}

pub fn task_key_of(task_id: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(task_id.as_bytes()))
}

pub fn js_whitespace(character: char) -> bool {
    crate::decisions::js_compat::is_js_space(character)
}

pub(crate) fn is_safe_integer(number: f64) -> bool {
    number.is_finite()
        && number.fract() == 0.0
        && number.abs() <= MAX_SAFE_INTEGER as f64
}

pub(crate) fn json_safe_integer(value: Option<&serde_json::Value>) -> Option<f64> {
    let number = value?.as_number()?.as_f64()?;
    is_safe_integer(number).then_some(number)
}

pub(crate) fn positive_json_safe_integer(value: Option<&serde_json::Value>) -> Option<u64> {
    let number = json_safe_integer(value)?;
    (number > 0.0).then_some(number as u64)
}
