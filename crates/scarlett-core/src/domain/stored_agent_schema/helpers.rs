use serde_json::{Map, Value};
use std::collections::HashSet;

pub(crate) const RULE_OPERATORS: [&str; 12] = [
    "equals",
    "not_equals",
    "contains",
    "not_contains",
    "greater_than",
    "less_than",
    "greater_than_or_equal",
    "less_than_or_equal",
    "in",
    "not_in",
    "exists",
    "not_exists",
];

pub fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub fn received_or_undefined(value: Option<&Value>) -> &'static str {
    value.map_or("undefined", received)
}

pub(crate) fn string_field(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_some_and(Value::is_string)
}

pub(crate) fn rule_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    string_field(map, "field")
        && map
            .get("operator")
            .and_then(Value::as_str)
            .is_some_and(|operator| RULE_OPERATORS.contains(&operator))
}

pub fn rule_group_valid(value: &Value, level: u8) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    matches!(
        map.get("operator").and_then(Value::as_str),
        Some("AND" | "OR")
    ) && map
        .get("conditions")
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().all(|condition| {
                rule_valid(condition) || (level < 2 && rule_group_valid(condition, level + 1))
            })
        })
}

pub(crate) fn rules_valid(map: &Map<String, Value>) -> bool {
    map.get("rules")
        .is_none_or(|rules| rule_group_valid(rules, 0))
}

pub(crate) fn instruction_block_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    match map.get("type").and_then(Value::as_str) {
        Some("text") => string_field(map, "content"),
        Some("prompt_block_ref") => string_field(map, "id") && rules_valid(map),
        Some("prompt_block") => string_field(map, "content") && rules_valid(map),
        _ => false,
    }
}

pub(crate) fn instructions_valid(value: &Value) -> bool {
    value.is_string()
        || value
            .as_array()
            .is_some_and(|blocks| blocks.iter().all(instruction_block_valid))
}

pub(crate) fn model_config_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| string_field(map, "provider") && string_field(map, "name"))
}

pub(crate) fn tool_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.get("description").is_none_or(Value::is_string) && rules_valid(map)
}

pub(crate) fn tool_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(tool_config_valid))
}

pub(crate) fn conditional_valid(value: &Value, valid: fn(&Value) -> bool) -> bool {
    valid(value)
        || value.as_array().is_some_and(|variants| {
            variants.iter().all(|variant| {
                variant
                    .as_object()
                    .is_some_and(|map| map.get("value").is_some_and(valid) && rules_valid(map))
            })
        })
}

pub(crate) fn union_issue(
    issues: &mut Vec<Value>,
    body: &Map<String, Value>,
    field: &str,
    valid: fn(&Value) -> bool,
) {
    if body.get(field).is_some_and(|value| !valid(value)) {
        issues.push(serde_json::json!({"field": field, "message": "Invalid input"}));
    }
}

pub(crate) fn typed_issue(
    issues: &mut Vec<Value>,
    body: &Map<String, Value>,
    field: &str,
    kind: &str,
    valid: fn(&Value) -> bool,
) {
    if let Some(value) = body.get(field).filter(|value| !valid(value)) {
        issues.push(serde_json::json!({
            "field": field,
            "message": format!("Invalid input: expected {kind}, received {}", received(value)),
        }));
    }
}

pub(crate) fn model_list_issues(body: &Map<String, Value>, issues: &mut Vec<Value>) {
    let Some(value) = body.get("modelList") else {
        return;
    };
    let Some(entries) = value.as_array() else {
        issues.push(serde_json::json!({
            "field": "modelList",
            "message": format!("Invalid input: expected array, received {}", received(value)),
        }));
        return;
    };
    const ENTRY_FIELDS: [(&str, &str); 5] = [
        ("id", "string"),
        ("provider", "string"),
        ("modelId", "string"),
        ("enabled", "boolean"),
        ("maxRetries", "number"),
    ];
    for (index, entry) in entries.iter().enumerate() {
        let path = format!("modelList.{index}");
        let Some(map) = entry.as_object() else {
            issues.push(serde_json::json!({
                "field": path,
                "message": format!("Invalid input: expected object, received {}", received(entry)),
            }));
            continue;
        };
        for (key, kind) in ENTRY_FIELDS {
            let field_value = map.get(key);
            let valid = field_value.is_some_and(|value| match kind {
                "string" => value.is_string(),
                "boolean" => value.is_boolean(),
                _ => value.is_number(),
            });
            if !valid {
                issues.push(serde_json::json!({
                    "field": format!("{path}.{key}"),
                    "message": format!("Invalid input: expected {kind}, received {}", received_or_undefined(field_value)),
                }));
            }
        }
    }
}

pub(crate) fn mcp_tools_config_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.get("tools").is_none_or(tool_record_valid))
}

pub(crate) fn mcp_tools_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(mcp_tools_config_valid))
}

pub(crate) fn skill_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    ["description", "instructions", "pin"]
        .iter()
        .all(|key| map.get(*key).is_none_or(Value::is_string))
        && map
            .get("strategy")
            .is_none_or(|strategy| matches!(strategy.as_str(), Some("latest" | "live")))
}

pub(crate) fn skill_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(skill_config_valid))
}

pub(crate) fn screencast_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.get("format")
        .is_none_or(|format| matches!(format.as_str(), Some("jpeg" | "png")))
        && map.get("quality").is_none_or(|quality| {
            quality
                .as_f64()
                .is_some_and(|quality| (0.0..=100.0).contains(&quality))
        })
        && ["maxWidth", "maxHeight", "everyNthFrame"]
            .iter()
            .all(|key| map.get(*key).is_none_or(Value::is_number))
}

pub(crate) fn browser_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    string_field(map, "provider")
        && map.get("headless").is_none_or(Value::is_boolean)
        && map.get("viewport").is_none_or(|viewport| {
            viewport.as_object().is_some_and(|viewport| {
                ["width", "height"]
                    .iter()
                    .all(|key| viewport.get(*key).is_some_and(Value::is_number))
            })
        })
        && map.get("timeout").is_none_or(Value::is_number)
        && map.get("screencast").is_none_or(screencast_valid)
}

pub(crate) fn browser_ref_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.get("type").and_then(Value::as_str) == Some("inline")
            && map.get("config").is_some_and(browser_config_valid)
    })
}

pub(crate) struct Issue {
    field: String,
    message: String,
    aborted: bool,
}

pub(crate) fn aborted_issue(field: &str, message: &str) -> Issue {
    Issue {
        field: field.to_owned(),
        message: message.to_owned(),
        aborted: true,
    }
}

pub(crate) fn expected_issue(field: &str, expected: &str, value: Option<&Value>) -> Issue {
    aborted_issue(
        field,
        &format!(
            "Invalid input: expected {expected}, received {}",
            received_or_undefined(value)
        ),
    )
}

pub(crate) fn union_outcome(field: &str, options: Vec<Vec<Issue>>) -> Vec<Issue> {
    if options.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    let mut lenient = options
        .into_iter()
        .filter(|issues| issues.iter().all(|issue| !issue.aborted));
    match (lenient.next(), lenient.next()) {
        (Some(only), None) => only,
        _ => vec![aborted_issue(field, "Invalid input")],
    }
}

pub(crate) fn ratio_issues(field: &str, map: &Map<String, Value>) -> Vec<Issue> {
    if map.get("type").and_then(Value::as_str) != Some("ratio") {
        return vec![aborted_issue(field, "Invalid input")];
    }
    let rate_field = format!("{field}.rate");
    let Some(rate) = map.get("rate").and_then(Value::as_f64) else {
        return vec![expected_issue(&rate_field, "number", map.get("rate"))];
    };
    let message = if rate < 0.0 {
        "Too small: expected number to be >=0"
    } else if rate > 1.0 {
        "Too big: expected number to be <=1"
    } else {
        return Vec::new();
    };
    vec![Issue {
        field: rate_field,
        message: message.to_owned(),
        aborted: false,
    }]
}

pub(crate) fn sampling_issues(field: &str, value: &Value) -> Vec<Issue> {
    let none = match value
        .as_object()
        .and_then(|map| map.get("type"))
        .and_then(Value::as_str)
    {
        Some("none") => Vec::new(),
        _ => vec![aborted_issue(field, "Invalid input")],
    };
    let ratio = value.as_object().map_or_else(
        || vec![aborted_issue(field, "Invalid input")],
        |map| ratio_issues(field, map),
    );
    union_outcome(field, vec![none, ratio])
}

pub(crate) fn scorer_config_issues(field: &str, value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![expected_issue(field, "object", Some(value))];
    };
    let mut issues = Vec::new();
    if let Some(description) = map.get("description").filter(|value| !value.is_string()) {
        issues.push(expected_issue(
            &format!("{field}.description"),
            "string",
            Some(description),
        ));
    }
    if let Some(sampling) = map.get("sampling") {
        issues.extend(sampling_issues(&format!("{field}.sampling"), sampling));
    }
    if !rules_valid(map) {
        issues.push(aborted_issue(&format!("{field}.rules"), "Invalid input"));
    }
    issues
}

pub(crate) fn scorer_record_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![expected_issue(field, "record", value)];
    };
    map.iter()
        .flat_map(|(key, config)| scorer_config_issues(&format!("{field}.{key}"), config))
        .collect()
}

pub(crate) fn conditional_issues(
    field: &str,
    value: &Value,
    static_issues: fn(&str, Option<&Value>) -> Vec<Issue>,
) -> Vec<Issue> {
    let variants = match value.as_array() {
        Some(variants) => variants
            .iter()
            .enumerate()
            .flat_map(|(index, variant)| {
                variant_issues(&format!("{field}.{index}"), variant, static_issues)
            })
            .collect(),
        None => vec![expected_issue(field, "array", Some(value))],
    };
    union_outcome(field, vec![static_issues(field, Some(value)), variants])
}

pub(crate) fn variant_issues(
    field: &str,
    variant: &Value,
    static_issues: fn(&str, Option<&Value>) -> Vec<Issue>,
) -> Vec<Issue> {
    let Some(map) = variant.as_object() else {
        return vec![expected_issue(field, "object", Some(variant))];
    };
    let mut issues = static_issues(&format!("{field}.value"), map.get("value"));
    if !rules_valid(map) {
        issues.push(aborted_issue(&format!("{field}.rules"), "Invalid input"));
    }
    issues
}

pub(crate) fn scorers_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("scorers").map_or_else(Vec::new, |value| {
        conditional_issues("scorers", value, scorer_record_issues)
    })
}

pub(crate) const DURABLE_UNKNOWN_KEYS: &str = "Stored-agent durable configuration only accepts cleanupTimeoutMs. Use createDurableAgent({ agent, ...executionOptions }) for durable execution options.";

pub(crate) fn durable_issues(body: &Map<String, Value>) -> Vec<Issue> {
    let Some(value) = body.get("durable") else {
        return Vec::new();
    };
    let boolean = if value.is_boolean() {
        Vec::new()
    } else {
        vec![expected_issue("durable", "boolean", Some(value))]
    };
    union_outcome("durable", vec![boolean, durable_object_issues(value)])
}

pub(crate) fn durable_object_issues(value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![expected_issue("durable", "object", Some(value))];
    };
    let mut issues = Vec::new();
    if let Some(timeout) = map.get("cleanupTimeoutMs") {
        let field = "durable.cleanupTimeoutMs";
        match timeout.as_f64() {
            None => issues.push(expected_issue(field, "number", Some(timeout))),
            Some(ms) if ms.fract() != 0.0 => {
                issues.push(expected_issue(field, "int", Some(timeout)));
            }
            Some(ms) if ms < 0.0 => issues.push(Issue {
                field: field.to_owned(),
                message: "Too small: expected number to be >=0".to_owned(),
                aborted: false,
            }),
            Some(_) => {}
        }
    }
    if map.keys().any(|key| key != "cleanupTimeoutMs") {
        issues.push(Issue {
            field: "durable".to_owned(),
            message: DURABLE_UNKNOWN_KEYS.to_owned(),
            aborted: false,
        });
    }
    issues
}

pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

pub(crate) fn soft_issue(field: &str, message: &str) -> Issue {
    Issue {
        field: field.to_owned(),
        message: message.to_owned(),
        aborted: false,
    }
}

pub(crate) fn min_one_string_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    match value.and_then(Value::as_str) {
        None => vec![aborted_issue(field, "Invalid input")],
        Some("") => vec![soft_issue(
            field,
            "Too small: expected string to have >=1 characters",
        )],
        Some(_) => Vec::new(),
    }
}

pub(crate) fn connection_label_issues(field: &str, label: &str) -> Vec<Issue> {
    let mut issues = Vec::new();
    if label.is_empty() {
        issues.push(soft_issue(field, "Connection label is required"));
    }
    if label.encode_utf16().count() > 32 {
        issues.push(soft_issue(
            field,
            "Connection label must be \u{2264} 32 characters",
        ));
    }
    if label.is_empty()
        || !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
    {
        issues.push(soft_issue(
            field,
            "Connection label may only contain letters, digits, spaces, _ and -",
        ));
    }
    issues
}

pub(crate) fn connection_issues(field: &str, value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    let mut issues = Vec::new();
    let kind_ok = map
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| matches!(kind, "author" | "invoker" | "platform"));
    if !kind_ok {
        issues.push(aborted_issue(&format!("{field}.kind"), "Invalid input"));
    }
    issues.extend(min_one_string_issues(
        &format!("{field}.toolkit"),
        map.get("toolkit"),
    ));
    if !string_field(map, "connectionId") {
        issues.push(aborted_issue(
            &format!("{field}.connectionId"),
            "Invalid input",
        ));
    }
    if let Some(label) = map.get("label") {
        match label.as_str() {
            Some(text) => issues.extend(connection_label_issues(&format!("{field}.label"), text)),
            None => issues.push(aborted_issue(&format!("{field}.label"), "Invalid input")),
        }
    }
    let scope_ok = map.get("scope").is_none_or(|scope| {
        scope
            .as_str()
            .is_some_and(|scope| matches!(scope, "shared" | "per-author" | "caller-supplied"))
    });
    if !scope_ok {
        issues.push(aborted_issue(&format!("{field}.scope"), "Invalid input"));
    }
    issues
}

pub(crate) fn connections_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    map.iter()
        .flat_map(|(toolkit, list)| {
            let list_field = format!("{field}.{toolkit}");
            match list.as_array() {
                Some(list) => list
                    .iter()
                    .enumerate()
                    .flat_map(|(index, conn)| {
                        connection_issues(&format!("{list_field}.{index}"), conn)
                    })
                    .collect::<Vec<Issue>>(),
                None => vec![aborted_issue(&list_field, "Invalid input")],
            }
        })
        .collect()
}

pub(crate) fn tool_meta_issues(field: &str, value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    let mut issues = Vec::new();
    if let Some(toolkit) = map.get("toolkit") {
        issues.extend(min_one_string_issues(
            &format!("{field}.toolkit"),
            Some(toolkit),
        ));
    }
    if map
        .get("description")
        .is_some_and(|description| !description.is_string())
    {
        issues.push(aborted_issue(
            &format!("{field}.description"),
            "Invalid input",
        ));
    }
    issues
}

pub(crate) fn tools_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    map.iter()
        .flat_map(|(name, meta)| tool_meta_issues(&format!("{field}.{name}"), meta))
        .collect()
}

pub(crate) fn tool_provider_config_issues(field: &str, value: &Value) -> Vec<Issue> {
    let Some(map) = value.as_object() else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    let mut issues = tools_issues(&format!("{field}.tools"), map.get("tools"));
    issues.extend(connections_issues(
        &format!("{field}.connections"),
        map.get("connections"),
    ));
    if issues.iter().any(|issue| issue.aborted) {
        return issues;
    }
    if let Some(connections) = map.get("connections").and_then(Value::as_object) {
        issues.extend(connection_label_rule_issues(field, connections));
    }
    issues
}

pub(crate) fn connection_label_rule_issues(
    field: &str,
    connections: &Map<String, Value>,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    for (toolkit, list) in connections {
        let Some(list) = list.as_array().filter(|list| list.len() >= 2) else {
            continue;
        };
        let mut seen = HashSet::new();
        for (index, conn) in list.iter().enumerate() {
            let label = conn.get("label").and_then(Value::as_str);
            let trimmed = label.map_or("", js_trim);
            let path = format!("{field}.connections.{toolkit}.{index}.label");
            if trimmed.is_empty() {
                issues.push(soft_issue(
                    &path,
                    &format!("Connection label is required on toolkit \"{toolkit}\" once it has two or more connections"),
                ));
            } else if !seen.insert(trimmed.to_lowercase()) {
                issues.push(soft_issue(
                    &path,
                    &format!(
                        "Duplicate connection label \"{}\" on toolkit \"{toolkit}\" (labels must be unique case-insensitively)",
                        match label {
                            Some(label) => label,
                            None => "",
                        }
                    ),
                ));
            }
        }
    }
    issues
}

pub(crate) fn tool_provider_record_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    map.iter()
        .flat_map(|(key, config)| tool_provider_config_issues(&format!("{field}.{key}"), config))
        .collect()
}

pub(crate) fn tool_providers_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("toolProviders").map_or_else(Vec::new, |value| {
        conditional_issues("toolProviders", value, tool_provider_record_issues)
    })
}

pub(crate) fn push_issues(issues: &mut Vec<Value>, found: Vec<Issue>) {
    issues.extend(
        found
            .into_iter()
            .map(|issue| serde_json::json!({"field": issue.field, "message": issue.message})),
    );
}

fn push_field_issue(
    issues: &mut Vec<Issue>,
    map: &Map<String, Value>,
    field: &str,
    key: &str,
    kind: &str,
    valid: fn(&Value) -> bool,
) {
    if let Some(value) = map.get(key).filter(|value| !valid(value)) {
        issues.push(expected_issue(&format!("{field}.{key}"), kind, Some(value)));
    }
}

fn push_active_tools_issues(issues: &mut Vec<Issue>, map: &Map<String, Value>, field: &str) {
    let Some(active) = map.get("activeTools") else {
        return;
    };
    match active.as_array() {
        Some(items) => issues.extend(
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| !item.is_string())
                .map(|(index, item)| {
                    expected_issue(
                        &format!("{field}.activeTools.{index}"),
                        "string",
                        Some(item),
                    )
                }),
        ),
        None => issues.push(expected_issue(
            &format!("{field}.activeTools"),
            "array",
            Some(active),
        )),
    }
}

fn push_aborted_once(issues: &mut Vec<Issue>, field: &str, invalid: bool, pushed: &mut bool) {
    if invalid && !*pushed {
        issues.push(aborted_issue(field, "Invalid input"));
        *pushed = true;
    }
}

pub(crate) fn default_options_static(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![expected_issue(field, "object", value)];
    };
    let mut issues = Vec::new();
    push_field_issue(&mut issues, map, field, "runId", "string", Value::is_string);
    push_field_issue(
        &mut issues,
        map,
        field,
        "savePerStep",
        "boolean",
        Value::is_boolean,
    );
    push_field_issue(
        &mut issues,
        map,
        field,
        "maxSteps",
        "number",
        Value::is_number,
    );
    push_active_tools_issues(&mut issues, map, field);
    push_field_issue(
        &mut issues,
        map,
        field,
        "maxProcessorRetries",
        "number",
        Value::is_number,
    );
    let settings_invalid = map
        .get("toolChoice")
        .is_some_and(|choice| !tool_choice_valid(choice))
        || map
            .get("modelSettings")
            .is_some_and(|settings| !model_settings_valid(settings));
    let mut aborted_pushed = false;
    push_aborted_once(&mut issues, field, settings_invalid, &mut aborted_pushed);
    push_boolean_field(&mut issues, map, field, "returnScorerData");
    let tracing_invalid = map
        .get("tracingOptions")
        .is_some_and(|options| !tracing_options_valid(options));
    push_aborted_once(&mut issues, field, tracing_invalid, &mut aborted_pushed);
    push_boolean_field(&mut issues, map, field, "requireToolApproval");
    push_boolean_field(&mut issues, map, field, "autoResumeSuspendedTools");
    push_boolean_field(&mut issues, map, field, "eagerToolExecution");
    let concurrency_invalid = map
        .get("toolCallConcurrency")
        .is_some_and(|concurrency| !tool_call_concurrency_valid(concurrency));
    push_aborted_once(&mut issues, field, concurrency_invalid, &mut aborted_pushed);
    push_boolean_field(&mut issues, map, field, "includeRawChunks");
    issues
}

pub(crate) fn push_boolean_field(
    issues: &mut Vec<Issue>,
    map: &Map<String, Value>,
    field: &str,
    key: &str,
) {
    if let Some(value) = map.get(key).filter(|value| !value.is_boolean()) {
        issues.push(expected_issue(
            &format!("{field}.{key}"),
            "boolean",
            Some(value),
        ));
    }
}

pub(crate) fn tracing_options_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional(map, "traceName", Value::is_string)
            && optional(map, "attributes", Value::is_object)
            && optional(map, "spanId", Value::is_string)
            && optional(map, "traceId", Value::is_string)
    })
}

pub(crate) fn tool_call_concurrency_valid(value: &Value) -> bool {
    value.is_number()
        || value.as_object().is_some_and(|map| {
            optional(map, "limit", Value::is_number)
                && optional(map, "strategy", |strategy| {
                    matches!(strategy.as_str(), Some("available" | "called"))
                })
        })
}

pub(crate) fn tool_choice_valid(value: &Value) -> bool {
    one_of(value, &["auto", "none", "required"])
        || value.as_object().is_some_and(|map| {
            map.get("type").and_then(Value::as_str) == Some("tool")
                && map.get("toolName").is_some_and(Value::is_string)
        })
}

pub(crate) fn model_settings_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        [
            "temperature",
            "maxTokens",
            "topP",
            "topK",
            "frequencyPenalty",
            "presencePenalty",
            "seed",
            "maxRetries",
        ]
        .into_iter()
        .all(|key| optional(map, key, Value::is_number))
            && optional(map, "stopSequences", |v| {
                v.as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
    })
}

pub(crate) fn default_options_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("defaultOptions").map_or_else(Vec::new, |value| {
        conditional_issues("defaultOptions", value, default_options_static)
    })
}

pub(crate) fn optional(
    map: &Map<String, Value>,
    key: &str,
    valid: impl Fn(&Value) -> bool,
) -> bool {
    map.get(key).is_none_or(valid)
}

pub(crate) fn one_of(value: &Value, allowed: &[&str]) -> bool {
    value.as_str().is_some_and(|text| allowed.contains(&text))
}

pub(crate) fn nonnegative_number(value: &Value) -> bool {
    value.as_f64().is_some_and(|number| number >= 0.0)
}

pub(crate) fn nonnegative_integer(value: &Value) -> bool {
    nonnegative_number(value) && value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

pub(crate) fn record_of_objects(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(Value::is_object))
}

pub(crate) fn message_history_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.get("maxTokens")
        .and_then(Value::as_f64)
        .is_some_and(|tokens| tokens >= 0.0)
        && optional(map, "atMaxRemoveTokens", |v| {
            v.as_f64().is_some_and(|tokens| tokens >= 0.0)
        })
}

pub(crate) fn semantic_recall_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.get("topK").is_some_and(Value::is_number)
            && map.get("messageRange").is_some_and(|range| {
                range.is_number()
                    || range.as_object().is_some_and(|bounds| {
                        bounds.get("before").is_some_and(Value::is_number)
                            && bounds.get("after").is_some_and(Value::is_number)
                    })
            })
            && optional(map, "scope", |v| one_of(v, &["thread", "resource"]))
            && optional(map, "threshold", |v| {
                v.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n))
            })
            && optional(map, "indexName", Value::is_string)
    })
}

pub(crate) fn title_generation_valid(value: &Value) -> bool {
    value.is_boolean()
        || value.as_object().is_some_and(|map| {
            optional(map, "model", Value::is_string)
                && optional(map, "instructions", Value::is_string)
                && optional(map, "minMessages", |v| {
                    v.as_f64().is_some_and(|n| n >= 1.0 && n.fract() == 0.0)
                })
                && optional(map, "emitEvent", Value::is_boolean)
        })
}

pub(crate) fn observation_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional(map, "model", Value::is_string)
            && optional(map, "messageTokens", Value::is_number)
            && optional(map, "modelSettings", Value::is_object)
            && optional(map, "providerOptions", record_of_objects)
            && optional(map, "maxTokensPerBatch", Value::is_number)
            && optional(map, "bufferTokens", |v| {
                v.is_number() || v.as_bool() == Some(false)
            })
            && optional(map, "bufferActivation", Value::is_number)
            && optional(map, "blockAfter", Value::is_number)
    })
}

pub(crate) fn reflection_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional(map, "model", Value::is_string)
            && optional(map, "observationTokens", Value::is_number)
            && optional(map, "modelSettings", Value::is_object)
            && optional(map, "providerOptions", record_of_objects)
            && optional(map, "blockAfter", Value::is_number)
            && optional(map, "bufferActivation", Value::is_number)
    })
}

pub(crate) fn observational_memory_valid(value: &Value) -> bool {
    value.is_boolean()
        || value.as_object().is_some_and(|map| {
            optional(map, "model", Value::is_string)
                && optional(map, "scope", |v| one_of(v, &["resource", "thread"]))
                && optional(map, "shareTokenBudget", Value::is_boolean)
                && optional(map, "observation", observation_config_valid)
                && optional(map, "reflection", reflection_config_valid)
        })
}
