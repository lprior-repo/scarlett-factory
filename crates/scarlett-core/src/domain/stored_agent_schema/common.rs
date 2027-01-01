pub use crate::domain::stored_agent_schema::helpers::*;
use serde_json::{Map, Value};
use std::collections::HashSet;

pub(crate) fn memory_config_valid(map: &Map<String, Value>) -> bool {
    optional(map, "options", |value| {
        value.as_object().is_some_and(|options| {
            optional(options, "readOnly", Value::is_boolean)
                && optional(options, "lastMessages", |v| {
                    v.as_bool() == Some(false) || nonnegative_integer(v)
                })
                && optional(options, "messageHistory", message_history_valid)
                && optional(options, "semanticRecall", |v| {
                    v.is_boolean() || semantic_recall_valid(v)
                })
                && optional(options, "generateTitle", title_generation_valid)
        })
    }) && optional(map, "vector", |v| {
        v.as_bool() == Some(false) || v.is_string()
    }) && optional(map, "embedder", Value::is_string)
        && optional(map, "embedderOptions", Value::is_object)
        && optional(map, "observationalMemory", observational_memory_valid)
}

pub(crate) fn memory_static_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(value) = value else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    if value.is_null() {
        return Vec::new();
    }
    let Some(map) = value.as_object() else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    match map.get("type") {
        None => memory_config_issues(field, field, map),
        Some(kind) if kind.as_str() == Some("id") => {
            min_one_string_issues(&format!("{field}.memoryId"), map.get("memoryId"))
        }
        Some(kind) if kind.as_str() == Some("inline") => {
            map.get("config").and_then(Value::as_object).map_or_else(
                || vec![aborted_issue(field, "Invalid input")],
                |config| memory_config_issues(field, &format!("{field}.config"), config),
            )
        }
        Some(_) => vec![aborted_issue(field, "Invalid input")],
    }
}

pub(crate) fn memory_config_issues(
    field: &str,
    path: &str,
    map: &Map<String, Value>,
) -> Vec<Issue> {
    if !memory_config_valid(map) {
        return vec![aborted_issue(field, "Invalid input")];
    }
    let Some(options) = map.get("options").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    let history_over_max = options
        .get("messageHistory")
        .and_then(Value::as_object)
        .is_some_and(|history| {
            match (
                history.get("maxTokens").and_then(Value::as_f64),
                history.get("atMaxRemoveTokens").and_then(Value::as_f64),
            ) {
                (Some(max), Some(at)) => at > max,
                _ => false,
            }
        });
    if history_over_max {
        issues.push(soft_issue(
            &format!("{path}.options.messageHistory"),
            "atMaxRemoveTokens cannot exceed maxTokens",
        ));
    }
    let semantic_enabled = options
        .get("semanticRecall")
        .is_some_and(|v| v.as_bool() == Some(true) || v.is_object());
    let has_text = |key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    };
    if semantic_enabled && !(has_text("vector") && has_text("embedder")) {
        issues.push(soft_issue(
            &format!("{path}.options.semanticRecall"),
            "Semantic recall requires both vector and embedder to be configured",
        ));
    }
    issues
}

pub(crate) fn optional_valid(
    map: &Map<String, Value>,
    key: &str,
    valid: fn(&Value) -> bool,
) -> bool {
    map.get(key).is_none_or(valid)
}

pub(crate) fn record_valid(value: &Value, valid: fn(&Value) -> bool) -> bool {
    value.as_object().is_some_and(|map| map.values().all(valid))
}

pub(crate) fn string_array_valid(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string))
}

pub(crate) fn provider_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        string_field(map, "provider") && map.get("config").is_some_and(Value::is_object)
    })
}

pub(crate) fn bm25_valid(value: &Value) -> bool {
    value.is_boolean()
        || value.as_object().is_some_and(|bm25| {
            optional_valid(bm25, "k1", Value::is_number)
                && optional_valid(bm25, "b", Value::is_number)
        })
}

pub(crate) fn search_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        [
            "vectorProvider",
            "embedderProvider",
            "embedderModel",
            "searchIndexName",
        ]
        .iter()
        .all(|key| optional_valid(map, key, Value::is_string))
            && optional_valid(map, "vectorConfig", Value::is_object)
            && optional_valid(map, "embedderConfig", Value::is_object)
            && optional_valid(map, "bm25", bm25_valid)
            && optional_valid(map, "autoIndexPaths", string_array_valid)
    })
}

pub(crate) fn workspace_tool_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        ["enabled", "requireApproval", "requireReadBeforeWrite"]
            .iter()
            .all(|key| optional_valid(map, key, Value::is_boolean))
    })
}

pub(crate) fn workspace_tools_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional_valid(map, "enabled", Value::is_boolean)
            && optional_valid(map, "requireApproval", Value::is_boolean)
            && optional_valid(map, "tools", |tools| {
                record_valid(tools, workspace_tool_config_valid)
            })
    })
}

pub(crate) fn snapshot_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        string_field(map, "name")
            && optional_valid(map, "description", Value::is_string)
            && optional_valid(map, "filesystem", provider_config_valid)
            && optional_valid(map, "sandbox", provider_config_valid)
            && optional_valid(map, "mounts", |mounts| {
                record_valid(mounts, provider_config_valid)
            })
            && optional_valid(map, "search", search_config_valid)
            && optional_valid(map, "skills", string_array_valid)
            && optional_valid(map, "tools", workspace_tools_config_valid)
            && optional_valid(map, "autoSync", Value::is_boolean)
            && optional_valid(map, "operationTimeout", Value::is_number)
    })
}

pub(crate) fn workspace_ref_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    match map.get("type").and_then(Value::as_str) {
        Some("id") => map.get("workspaceId").is_some_and(Value::is_string),
        Some("provider") => {
            map.get("provider").is_some_and(Value::is_string)
                && map.get("config").is_some_and(Value::is_object)
        }
        Some("inline") => map.get("config").is_some_and(snapshot_config_valid),
        _ => false,
    }
}

pub(crate) fn memory_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("memory").map_or_else(Vec::new, |value| {
        conditional_issues("memory", value, memory_static_issues)
    })
}

pub(crate) const PROCESSOR_PHASES: [&str; 6] = [
    "processInput",
    "processInputStep",
    "processOutputStream",
    "processOutputResult",
    "processOutputStep",
    "processToolResult",
];

pub(crate) fn processor_graph_valid(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|map| map.get("steps"))
        .and_then(Value::as_array)
        .is_some_and(|entries| entries.iter().all(|entry| processor_entry_valid(entry, 0)))
}

pub(crate) fn processor_entry_valid(value: &Value, level: u8) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    let nests = level < 2;
    match map.get("type").and_then(Value::as_str) {
        Some("step") => map.get("step").is_some_and(processor_step_valid),
        Some("parallel") if nests => {
            map.get("branches")
                .and_then(Value::as_array)
                .is_some_and(|branches| {
                    branches.iter().all(|branch| {
                        branch.as_array().is_some_and(|entries| {
                            entries
                                .iter()
                                .all(|entry| processor_entry_valid(entry, level + 1))
                        })
                    })
                })
        }
        Some("conditional") if nests => map
            .get("conditions")
            .and_then(Value::as_array)
            .is_some_and(|conditions| {
                conditions.iter().all(|condition| {
                    condition.as_object().is_some_and(|condition| {
                        condition
                            .get("steps")
                            .and_then(Value::as_array)
                            .is_some_and(|entries| {
                                entries
                                    .iter()
                                    .all(|entry| processor_entry_valid(entry, level + 1))
                            })
                            && optional(condition, "rules", |rules| rule_group_valid(rules, 0))
                    })
                })
            }),
        _ => false,
    }
}

pub(crate) fn processor_step_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        string_field(map, "id")
            && string_field(map, "providerId")
            && map.get("config").is_some_and(Value::is_object)
            && map
                .get("enabledPhases")
                .and_then(Value::as_array)
                .is_some_and(|phases| phases.iter().all(|phase| one_of(phase, &PROCESSOR_PHASES)))
    })
}

pub(crate) fn processor_entry_empty_phases(value: &Value, path: &str, out: &mut Vec<String>) {
    let Some(map) = value.as_object() else {
        return;
    };
    match map.get("type").and_then(Value::as_str) {
        Some("step") => {
            let empty = map
                .get("step")
                .and_then(|step| step.get("enabledPhases"))
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty);
            if empty {
                out.push(format!("{path}.step.enabledPhases"));
            }
        }
        Some("parallel") => {
            let branches = map
                .get("branches")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            for (branch_index, branch) in branches.enumerate() {
                for (entry_index, entry) in branch.as_array().into_iter().flatten().enumerate() {
                    let child = format!("{path}.branches.{branch_index}.{entry_index}");
                    processor_entry_empty_phases(entry, &child, out);
                }
            }
        }
        Some("conditional") => {
            let conditions = map
                .get("conditions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            for (condition_index, condition) in conditions.enumerate() {
                let steps = condition
                    .get("steps")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                for (step_index, entry) in steps.enumerate() {
                    let child = format!("{path}.conditions.{condition_index}.steps.{step_index}");
                    processor_entry_empty_phases(entry, &child, out);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn processor_graph_empty_phases(graph: &Value, prefix: &str, out: &mut Vec<String>) {
    let entries = graph
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for (index, entry) in entries.enumerate() {
        processor_entry_empty_phases(entry, &format!("{prefix}.steps.{index}"), out);
    }
}

pub(crate) fn processor_field_issues(
    body: &Map<String, Value>,
    field: &str,
    issues: &mut Vec<Value>,
) {
    let Some(value) = body.get(field) else {
        return;
    };
    if !conditional_valid(value, processor_graph_valid) {
        issues.push(serde_json::json!({"field": field, "message": "Invalid input"}));
        return;
    }
    let mut empty = Vec::new();
    match value.as_array() {
        Some(variants) => {
            for (index, variant) in variants.iter().enumerate() {
                if let Some(graph) = variant.get("value") {
                    let prefix = format!("{field}.{index}.value");
                    processor_graph_empty_phases(graph, &prefix, &mut empty);
                }
            }
        }
        None => processor_graph_empty_phases(value, field, &mut empty),
    }
    for path in empty {
        issues.push(serde_json::json!({
            "field": path,
            "message": "Too small: expected array to have >=1 items",
        }));
    }
}
