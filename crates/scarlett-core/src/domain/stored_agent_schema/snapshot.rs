pub use crate::domain::stored_agent_schema::common::*;
use serde_json::{Map, Value};

pub fn snapshot_config_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    typed_issue(&mut issues, body, "name", "string", Value::is_string);
    typed_issue(&mut issues, body, "description", "string", Value::is_string);
    union_issue(&mut issues, body, "instructions", instructions_valid);
    union_issue(&mut issues, body, "model", |value| {
        conditional_valid(value, model_config_valid)
    });
    model_list_issues(body, &mut issues);
    union_issue(&mut issues, body, "tools", |value| {
        conditional_valid(value, tool_record_valid)
    });
    push_issues(&mut issues, default_options_issues(body));
    union_issue(&mut issues, body, "workflows", |value| {
        conditional_valid(value, tool_record_valid)
    });
    union_issue(&mut issues, body, "agents", |value| {
        conditional_valid(value, tool_record_valid)
    });
    union_issue(&mut issues, body, "integrationTools", |value| {
        conditional_valid(value, mcp_tools_record_valid)
    });
    push_issues(&mut issues, tool_providers_issues(body));
    union_issue(&mut issues, body, "mcpClients", |value| {
        conditional_valid(value, mcp_tools_record_valid)
    });
    processor_field_issues(body, "inputProcessors", &mut issues);
    processor_field_issues(body, "outputProcessors", &mut issues);
    push_issues(&mut issues, memory_issues(body));
    push_issues(&mut issues, scorers_issues(body));
    union_issue(&mut issues, body, "skills", |value| {
        conditional_valid(value, skill_record_valid)
    });
    union_issue(&mut issues, body, "workspace", |value| {
        conditional_valid(value, workspace_ref_valid)
    });
    union_issue(&mut issues, body, "browser", |value| {
        value.is_boolean() || value.is_null() || conditional_valid(value, browser_ref_valid)
    });
    typed_issue(
        &mut issues,
        body,
        "requestContextSchema",
        "record",
        Value::is_object,
    );
    push_issues(&mut issues, durable_issues(body));
    union_issue(&mut issues, body, "knowledge", |value| {
        value.is_string() || value.is_object()
    });
    union_issue(&mut issues, body, "scopes", |value| {
        value.as_array().is_some_and(|scopes| {
            scopes.iter().all(serde_json::Value::is_string)
        })
    });
    issues
}
