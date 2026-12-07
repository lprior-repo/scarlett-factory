//! Port of `tools/permissions.js`: which Factory tools get an explicit `allow` on a new session.

/// Factory tools that run without asking. They fall into the SDK's `mcp` category, whose default
/// policy is `ask`, so each needs an explicit per-session `allow`.
pub const FACTORY_TOOLS_WITHOUT_APPROVAL: [&str; 22] = [
    "factory_list_work_items",
    "factory_inspect_work_item",
    "factory_list_attention",
    "factory_list_audit_events",
    "factory_create_work_item",
    "factory_update_work_item",
    "factory_transition_work_item",
    "factory_retry_decision",
    "factory_dismiss_decision",
    "factory_resolve_proposal",
    "factory_subscribe_work_item",
    "factory_unsubscribe_work_item",
    "factory_signal_session",
    "factory_message_origin",
    "factory_list_side_sessions",
    "factory_subscribe_session",
    "factory_unsubscribe_session",
    "factory_start_session",
    "factory_answer_approval",
    "factory_switch_session_model",
    "factory_recreate_sandbox",
    "factory_sandbox_port_url",
];

/// The tools to set to `allow`, in order. Empty when the session is not in a Factory project,
/// when an explicit `mcp` category policy is set, or for tools that already have a rule:
/// a person's own choices always win.
pub fn plan_factory_tool_grants<'a>(
    in_factory_project: bool,
    mcp_category_set: bool,
    has_tool_rule: impl Fn(&str) -> bool,
    tool_names: &[&'a str],
) -> Vec<&'a str> {
    if !in_factory_project || mcp_category_set {
        return Vec::new();
    }
    tool_names
        .iter()
        .copied()
        .filter(|name| !has_tool_rule(name))
        .collect()
}
