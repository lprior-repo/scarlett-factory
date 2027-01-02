pub mod api_runs;
pub mod background;
pub mod api_vault;
pub mod environment;
pub mod provider_registry_sync;
pub mod safe_git;
pub mod session_runtime;
pub mod workflow;

pub mod uri {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, PercentEncode, utf8_percent_encode};

    pub(crate) const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    const JS_COMPONENT: &AsciiSet = &PATH_SEGMENT
        .remove(b'!')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');

    pub fn encode_uri_component(text: &str) -> PercentEncode<'_> {
        utf8_percent_encode(text, JS_COMPONENT)
    }
}

pub mod adapters;
pub mod agents;
pub mod artifacts;
pub mod auth;
pub mod boards;
mod evidence;
pub mod cli {
    pub mod fleet_control;
    pub mod verify;
}
pub mod daily;
pub mod digital_twin;
pub mod dispatcher;
pub mod embed;
pub mod events;
#[path = "run_api/mod.rs"]
pub mod run_api;
pub mod feed;
pub mod fleet_config;
pub mod fleet_identity;
pub mod fleet_metrics;
pub mod fleet_pressure;
pub mod fleet_schema;
pub mod fleet_turn_lease;
pub mod fleet_workflow_route;
pub mod fleet_workspace;
pub mod flow;
pub mod funding_policy;
pub mod github;
pub mod gitlab;
pub mod goals;
pub mod health;
pub mod integration_core;
pub mod js_date;
pub mod knowledge_context;
pub mod knowledge;
pub mod knowledge_access;
pub mod linear;
pub mod live_sessions;
pub mod mcp;
pub mod memory;
pub mod metrics;
pub mod observation;
pub mod outbound_http;
pub mod pg;
pub mod processors;
pub mod providers;
pub mod reconcile_attach;
pub mod run_start;
mod runtime_time;
pub mod sandbox;
pub mod sessions;
pub mod settings;
pub mod stream;
pub mod turn;
pub mod turn_pg;
pub mod workspace;
pub mod workspace_sandbox;

/// The text of a JSON string that is present and not empty.
pub(crate) fn non_empty_str(value: &serde_json::Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

/// A string that is present and not empty.
pub(crate) fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}
