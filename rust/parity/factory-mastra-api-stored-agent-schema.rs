//! Native port of the shipped stored-agent snapshot config zod schema
//! (`snapshotConfigSchema` in stored-agents-DcyDMKP2.js) as used by export and
//! change-request bodies. zod 4 reports every failing union as one `Invalid input`
//! issue at the union's own path, so union fields only need a validity check; the
//! non-union fields carry zod's typed messages and nested paths.

use serde_json::{Map, Value};
use std::collections::HashSet;

use super::factory_mastra_api_stored_agents::{received, received_or_undefined};

/// `ruleSchema.operator`.
const RULE_OPERATORS: [&str; 12] = [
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

fn string_field(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_some_and(Value::is_string)
}

/// `ruleSchema`.
fn rule_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    string_field(map, "field")
        && map
            .get("operator")
            .and_then(Value::as_str)
            .is_some_and(|operator| RULE_OPERATORS.contains(&operator))
}

/// `ruleGroupSchema` (`level` 0) and its depth-limited variants: rule groups nest at most
/// two levels below the top, and the deepest level holds rules only.
fn rule_group_valid(value: &Value, level: u8) -> bool {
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

/// An optional `rules` key: absent is valid, and `null` is not (zod `optional` takes only `undefined`).
fn rules_valid(map: &Map<String, Value>) -> bool {
    map.get("rules")
        .is_none_or(|rules| rule_group_valid(rules, 0))
}

/// `agentInstructionBlockSchema`, discriminated on `type`.
fn instruction_block_valid(value: &Value) -> bool {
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

/// `instructionsSchema`: a string or an array of instruction blocks.
fn instructions_valid(value: &Value) -> bool {
    value.is_string()
        || value
            .as_array()
            .is_some_and(|blocks| blocks.iter().all(instruction_block_valid))
}

/// `modelConfigSchema` (passthrough, so extra keys are kept).
fn model_config_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| string_field(map, "provider") && string_field(map, "name"))
}

/// `toolConfigSchema`, shared by tools, workflows and agents.
fn tool_config_valid(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.get("description").is_none_or(Value::is_string) && rules_valid(map)
}

/// `toolsConfigSchema` and the record-of-tool-config fields.
fn tool_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(tool_config_valid))
}

/// `conditionalFieldSchema`: a static value or an array of `{ value, rules? }` variants.
fn conditional_valid(value: &Value, valid: fn(&Value) -> bool) -> bool {
    valid(value)
        || value.as_array().is_some_and(|variants| {
            variants.iter().all(|variant| {
                variant
                    .as_object()
                    .is_some_and(|map| map.get("value").is_some_and(valid) && rules_valid(map))
            })
        })
}

/// One zod `Invalid input` issue when an optional union-typed field is present and invalid.
fn union_issue(
    issues: &mut Vec<Value>,
    body: &Map<String, Value>,
    field: &str,
    valid: fn(&Value) -> bool,
) {
    if body.get(field).is_some_and(|value| !valid(value)) {
        issues.push(serde_json::json!({"field": field, "message": "Invalid input"}));
    }
}

/// A present optional field whose zod type is not a union: `Invalid input: expected {kind}, received {type}`.
fn typed_issue(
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

/// `modelListEntrySchema` elements of `modelList`, with nested paths in zod's shape order.
fn model_list_issues(body: &Map<String, Value>, issues: &mut Vec<Value>) {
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

/// `mcpClientToolsConfigSchema`: `{ tools?: record of tool config }`.
fn mcp_tools_config_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.get("tools").is_none_or(tool_record_valid))
}

/// Record of `mcpClientToolsConfigSchema`, used by `integrationTools` and `mcpClients`.
fn mcp_tools_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(mcp_tools_config_valid))
}

/// `skillConfigSchema`.
fn skill_config_valid(value: &Value) -> bool {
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

/// Record of `skillConfigSchema`.
fn skill_record_valid(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(skill_config_valid))
}

/// `screencastOptionsSchema`.
fn screencast_valid(value: &Value) -> bool {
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

/// `browserConfigSchema`.
fn browser_config_valid(value: &Value) -> bool {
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

/// `browserRefSchema`: only the inline form is accepted.
fn browser_ref_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.get("type").and_then(Value::as_str) == Some("inline")
            && map.get("config").is_some_and(browser_config_valid)
    })
}

/// A zod issue from a field validator. `aborted` mirrors zod's `continue: false`: an aborted
/// issue fails its union option outright, while a non-aborted one (range checks, unknown keys)
/// lets a sole surviving option report its own messages.
struct Issue {
    field: String,
    message: String,
    aborted: bool,
}

fn aborted_issue(field: &str, message: &str) -> Issue {
    Issue {
        field: field.to_owned(),
        message: message.to_owned(),
        aborted: true,
    }
}

/// `Invalid input: expected {expected}, received {type}` for a value of the wrong type.
fn expected_issue(field: &str, expected: &str, value: Option<&Value>) -> Issue {
    aborted_issue(
        field,
        &format!(
            "Invalid input: expected {expected}, received {}",
            received_or_undefined(value)
        ),
    )
}

/// zod 4 `union`: an option with no issues passes. Otherwise, when exactly one option has no
/// aborting issue, its issues are reported as-is; any other failure is `Invalid input` at the
/// union path.
fn union_outcome(field: &str, options: Vec<Vec<Issue>>) -> Vec<Issue> {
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

/// `ratioSampling`: `rate` is `z.number().min(0).max(1)`, so range violations do not abort.
fn ratio_issues(field: &str, map: &Map<String, Value>) -> Vec<Issue> {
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

/// `scorerConfigSchema.sampling`: `{ type: "none" }` or `{ type: "ratio", rate }`.
fn sampling_issues(field: &str, value: &Value) -> Vec<Issue> {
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

/// `scorerConfigSchema`: optional `description` string, optional `sampling`, optional `rules`.
fn scorer_config_issues(field: &str, value: &Value) -> Vec<Issue> {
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

/// `z.record(z.string(), scorerConfigSchema)`: every key's config issues, in key order.
fn scorer_record_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![expected_issue(field, "record", value)];
    };
    map.iter()
        .flat_map(|(key, config)| scorer_config_issues(&format!("{field}.{key}"), config))
        .collect()
}

/// `conditionalFieldSchema(valueSchema)`: the static value, or a list of `{ value, rules? }`.
fn conditional_issues(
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

fn variant_issues(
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

/// `scorers: conditionalFieldSchema(z.record(z.string(), scorerConfigSchema)).optional()`.
fn scorers_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("scorers").map_or_else(Vec::new, |value| {
        conditional_issues("scorers", value, scorer_record_issues)
    })
}

const DURABLE_UNKNOWN_KEYS: &str = "Stored-agent durable configuration only accepts cleanupTimeoutMs. Use createDurableAgent({ agent, ...executionOptions }) for durable execution options.";

/// `durableConfigSchema`: a boolean, or a strict object whose only key is `cleanupTimeoutMs`.
fn durable_issues(body: &Map<String, Value>) -> Vec<Issue> {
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

fn durable_object_issues(value: &Value) -> Vec<Issue> {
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

/// JavaScript `String.prototype.trim`: Unicode White_Space without U+0085, plus U+FEFF.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// A non-aborting zod issue, such as a `min`, `max`, or `regex` check.
fn soft_issue(field: &str, message: &str) -> Issue {
    Issue {
        field: field.to_owned(),
        message: message.to_owned(),
        aborted: false,
    }
}

/// `z.string().min(1)`: a missing or non-string value aborts, while an empty string does not.
fn min_one_string_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    match value.and_then(Value::as_str) {
        None => vec![aborted_issue(field, "Invalid input")],
        Some("") => vec![soft_issue(
            field,
            "Too small: expected string to have >=1 characters",
        )],
        Some(_) => Vec::new(),
    }
}

/// `labelSchema`: `min(1)`, `max(32)`, then the character class. Every check continues, so an
/// empty label reports both the `min` and the `regex` message.
fn connection_label_issues(field: &str, label: &str) -> Vec<Issue> {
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

/// `connectionSchema`: `kind`, `toolkit`, `connectionId`, then the optional `label` and `scope`.
fn connection_issues(field: &str, value: &Value) -> Vec<Issue> {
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

/// `connections: z.record(z.string(), z.array(connectionSchema))`.
fn connections_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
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

/// `toolMetaSchema`: an optional non-empty `toolkit` and an optional `description` string.
fn tool_meta_issues(field: &str, value: &Value) -> Vec<Issue> {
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

/// `tools: z.record(z.string(), toolMetaSchema)`.
fn tools_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    map.iter()
        .flat_map(|(name, meta)| tool_meta_issues(&format!("{field}.{name}"), meta))
        .collect()
}

/// `toolProviderConfigSchema`: the `tools` and `connections` records, then the label
/// `superRefine`, which zod runs only when the object shape raised no aborting issue.
fn tool_provider_config_issues(field: &str, value: &Value) -> Vec<Issue> {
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

/// The `superRefine` over each toolkit with two or more connections: labels must be non-blank
/// and unique case-insensitively. These issues do not abort.
fn connection_label_rule_issues(field: &str, connections: &Map<String, Value>) -> Vec<Issue> {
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
                        label.unwrap_or_default()
                    ),
                ));
            }
        }
    }
    issues
}

/// `toolProvidersSchema`: `z.record(z.string(), toolProviderConfigSchema)`.
fn tool_provider_record_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![aborted_issue(field, "Invalid input")];
    };
    map.iter()
        .flat_map(|(key, config)| tool_provider_config_issues(&format!("{field}.{key}"), config))
        .collect()
}

/// `toolProviders: conditionalFieldSchema(toolProvidersSchema).optional()`.
fn tool_providers_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("toolProviders").map_or_else(Vec::new, |value| {
        conditional_issues("toolProviders", value, tool_provider_record_issues)
    })
}

fn push_issues(issues: &mut Vec<Value>, found: Vec<Issue>) {
    issues.extend(
        found
            .into_iter()
            .map(|issue| serde_json::json!({"field": issue.field, "message": issue.message})),
    );
}

/// `defaultOptionsSchema` (passthrough): every known member, in schema key order. A bad nested
/// `toolChoice`, `modelSettings`, `tracingOptions`, or `toolCallConcurrency` aborts the whole field
/// with one issue, while top-level primitive members report their own paths, as the original does.
fn default_options_static(field: &str, value: Option<&Value>) -> Vec<Issue> {
    let Some(map) = value.and_then(Value::as_object) else {
        return vec![expected_issue(field, "object", value)];
    };
    let mut issues = Vec::new();
    if let Some(run_id) = map.get("runId").filter(|value| !value.is_string()) {
        issues.push(expected_issue(
            &format!("{field}.runId"),
            "string",
            Some(run_id),
        ));
    }
    if let Some(save) = map.get("savePerStep").filter(|value| !value.is_boolean()) {
        issues.push(expected_issue(
            &format!("{field}.savePerStep"),
            "boolean",
            Some(save),
        ));
    }
    if let Some(max_steps) = map.get("maxSteps").filter(|value| !value.is_number()) {
        issues.push(expected_issue(
            &format!("{field}.maxSteps"),
            "number",
            Some(max_steps),
        ));
    }
    if let Some(active) = map.get("activeTools") {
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
    if let Some(retries) = map
        .get("maxProcessorRetries")
        .filter(|value| !value.is_number())
    {
        issues.push(expected_issue(
            &format!("{field}.maxProcessorRetries"),
            "number",
            Some(retries),
        ));
    }
    let tool_choice_invalid = map
        .get("toolChoice")
        .is_some_and(|choice| !tool_choice_valid(choice));
    let model_settings_invalid = map
        .get("modelSettings")
        .is_some_and(|settings| !model_settings_valid(settings));
    let mut aborted_pushed = tool_choice_invalid || model_settings_invalid;
    if aborted_pushed {
        issues.push(aborted_issue(field, "Invalid input"));
    }
    push_boolean_field(&mut issues, map, field, "returnScorerData");
    let tracing_invalid = map
        .get("tracingOptions")
        .is_some_and(|options| !tracing_options_valid(options));
    if tracing_invalid && !aborted_pushed {
        issues.push(aborted_issue(field, "Invalid input"));
        aborted_pushed = true;
    }
    push_boolean_field(&mut issues, map, field, "requireToolApproval");
    push_boolean_field(&mut issues, map, field, "autoResumeSuspendedTools");
    push_boolean_field(&mut issues, map, field, "eagerToolExecution");
    let concurrency_invalid = map
        .get("toolCallConcurrency")
        .is_some_and(|concurrency| !tool_call_concurrency_valid(concurrency));
    if concurrency_invalid && !aborted_pushed {
        issues.push(aborted_issue(field, "Invalid input"));
    }
    push_boolean_field(&mut issues, map, field, "includeRawChunks");
    issues
}

/// A boolean member that is present but not a boolean, reported at `{field}.{key}`.
fn push_boolean_field(issues: &mut Vec<Issue>, map: &Map<String, Value>, field: &str, key: &str) {
    if let Some(value) = map.get(key).filter(|value| !value.is_boolean()) {
        issues.push(expected_issue(
            &format!("{field}.{key}"),
            "boolean",
            Some(value),
        ));
    }
}

/// `tracingOptions`: optional string `traceName`, `spanId`, and `traceId`, and an optional object
/// `attributes`.
fn tracing_options_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional(map, "traceName", Value::is_string)
            && optional(map, "attributes", Value::is_object)
            && optional(map, "spanId", Value::is_string)
            && optional(map, "traceId", Value::is_string)
    })
}

/// `toolCallConcurrency`: a number, or an object with an optional `limit` number and an optional
/// `strategy` of `available` or `called`.
fn tool_call_concurrency_valid(value: &Value) -> bool {
    value.is_number()
        || value.as_object().is_some_and(|map| {
            optional(map, "limit", Value::is_number)
                && optional(map, "strategy", |strategy| {
                    matches!(strategy.as_str(), Some("available" | "called"))
                })
        })
}

/// `toolChoiceSchema`: `auto`, `none`, `required`, or `{ type: 'tool', toolName }`.
fn tool_choice_valid(value: &Value) -> bool {
    one_of(value, &["auto", "none", "required"])
        || value.as_object().is_some_and(|map| {
            map.get("type").and_then(Value::as_str) == Some("tool")
                && map.get("toolName").is_some_and(Value::is_string)
        })
}

/// `modelSettings`: optional numeric settings and an optional string array.
fn model_settings_valid(value: &Value) -> bool {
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

/// `defaultOptions: conditionalFieldSchema(defaultOptionsSchema).optional()`.
fn default_options_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("defaultOptions").map_or_else(Vec::new, |value| {
        conditional_issues("defaultOptions", value, default_options_static)
    })
}

/// `optional()`: an absent member passes; a present member must satisfy `valid`.
fn optional(map: &Map<String, Value>, key: &str, valid: impl Fn(&Value) -> bool) -> bool {
    map.get(key).is_none_or(valid)
}

/// `z.enum([...])` over string values.
fn one_of(value: &Value, allowed: &[&str]) -> bool {
    value.as_str().is_some_and(|text| allowed.contains(&text))
}

/// `z.number().nonnegative()`.
fn nonnegative_number(value: &Value) -> bool {
    value.as_f64().is_some_and(|number| number >= 0.0)
}

/// `z.number().int().nonnegative()`.
fn nonnegative_integer(value: &Value) -> bool {
    nonnegative_number(value) && value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

/// `z.record(z.string(), z.record(z.string(), z.unknown()).optional())`.
fn record_of_objects(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(Value::is_object))
}

/// `messageHistorySchema`: `maxTokens` is nonnegative and `atMaxRemoveTokens` cannot exceed it.
fn message_history_valid(value: &Value) -> bool {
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

/// `semanticRecallSchema`.
fn semantic_recall_valid(value: &Value) -> bool {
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

/// `titleGenerationSchema`: a boolean or the object form.
fn title_generation_valid(value: &Value) -> bool {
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

/// `serializedObservationConfigSchema`.
fn observation_config_valid(value: &Value) -> bool {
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

/// `serializedReflectionConfigSchema`.
fn reflection_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional(map, "model", Value::is_string)
            && optional(map, "observationTokens", Value::is_number)
            && optional(map, "modelSettings", Value::is_object)
            && optional(map, "providerOptions", record_of_objects)
            && optional(map, "blockAfter", Value::is_number)
            && optional(map, "bufferActivation", Value::is_number)
    })
}

/// `serializedObservationalMemoryConfigSchema`: a boolean or the object form.
fn observational_memory_valid(value: &Value) -> bool {
    value.is_boolean()
        || value.as_object().is_some_and(|map| {
            optional(map, "model", Value::is_string)
                && optional(map, "scope", |v| one_of(v, &["resource", "thread"]))
                && optional(map, "shareTokenBudget", Value::is_boolean)
                && optional(map, "observation", observation_config_valid)
                && optional(map, "reflection", reflection_config_valid)
        })
}

/// `serializedMemoryConfigSchema`: the shared fields plus `hasSemanticRecallDependencies`.
fn memory_config_valid(map: &Map<String, Value>) -> bool {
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

/// `storedMemoryRefSchema` issues: a `type` discriminator selects the `id` or `inline` branch,
/// and a legacy untagged config has no `type` key. Refinements report at `memory.options.*`, or
/// at `memory.config.options.*` for `inline`, whose config is nested under `config`.
fn memory_static_issues(field: &str, value: Option<&Value>) -> Vec<Issue> {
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

/// A memory config: aborts at `field` when the shape is invalid, otherwise reports its refinements
/// under `path`.
fn memory_config_issues(field: &str, path: &str, map: &Map<String, Value>) -> Vec<Issue> {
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

/// `optional(valid)`: an absent key passes; a present `null` or any other value must satisfy `valid`.
fn optional_valid(map: &Map<String, Value>, key: &str, valid: fn(&Value) -> bool) -> bool {
    map.get(key).is_none_or(valid)
}

/// `z.record(z.string(), valid)`: a plain object whose every value satisfies `valid`.
fn record_valid(value: &Value, valid: fn(&Value) -> bool) -> bool {
    value.as_object().is_some_and(|map| map.values().all(valid))
}

/// `z.array(z.string())`.
fn string_array_valid(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string))
}

/// `filesystemConfigSchema` and `sandboxConfigSchema`: a `provider` string and a `config` record.
fn provider_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        string_field(map, "provider") && map.get("config").is_some_and(Value::is_object)
    })
}

/// `bm25`: a boolean, or an object with optional numeric `k1` and `b`.
fn bm25_valid(value: &Value) -> bool {
    value.is_boolean()
        || value.as_object().is_some_and(|bm25| {
            optional_valid(bm25, "k1", Value::is_number)
                && optional_valid(bm25, "b", Value::is_number)
        })
}

/// `searchConfigSchema`: every key is optional.
fn search_config_valid(value: &Value) -> bool {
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

/// `workspaceToolConfigSchema`: optional boolean flags.
fn workspace_tool_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        ["enabled", "requireApproval", "requireReadBeforeWrite"]
            .iter()
            .all(|key| optional_valid(map, key, Value::is_boolean))
    })
}

/// `workspaceToolsConfigSchema`: optional defaults and a record of per-tool overrides.
fn workspace_tools_config_valid(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        optional_valid(map, "enabled", Value::is_boolean)
            && optional_valid(map, "requireApproval", Value::is_boolean)
            && optional_valid(map, "tools", |tools| {
                record_valid(tools, workspace_tool_config_valid)
            })
    })
}

/// `snapshotConfigSchema`, the inline workspace config: `name` is required, every other key optional.
/// Unknown keys are stripped by zod, so they are accepted.
fn snapshot_config_valid(value: &Value) -> bool {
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

/// `workspaceRefSchema`: `id` and `provider` are checked; the `inline` config is the full
/// `snapshotConfigSchema`. zod reports every nested failure as one `Invalid input` at `workspace`,
/// because the outer conditional union has no non-aborting option.
fn workspace_ref_valid(value: &Value) -> bool {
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

/// `memory` as a conditional field: absent or `null` is valid, a single ref or a variant array.
fn memory_issues(body: &Map<String, Value>) -> Vec<Issue> {
    body.get("memory").map_or_else(Vec::new, |value| {
        conditional_issues("memory", value, memory_static_issues)
    })
}

/// `processorPhaseSchema$1`.
const PROCESSOR_PHASES: [&str; 6] = [
    "processInput",
    "processInputStep",
    "processOutputStream",
    "processOutputResult",
    "processOutputStep",
    "processToolResult",
];

/// `storedProcessorGraphSchema` type-level validity. Empty `enabledPhases` is a non-aborting
/// refinement and is reported by `processor_graph_empty_phases` instead.
fn processor_graph_valid(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|map| map.get("steps"))
        .and_then(Value::as_array)
        .is_some_and(|entries| entries.iter().all(|entry| processor_entry_valid(entry, 0)))
}

/// `processorGraphEntrySchema` at nesting `level`. Level 0 is the top level and nests two
/// further levels; level 2 is the leaf depth and allows only `step`.
fn processor_entry_valid(value: &Value, level: u8) -> bool {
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

/// `processorGraphStepSchema` type-level validity, with `enabledPhases` drawn from the phases.
fn processor_step_valid(value: &Value) -> bool {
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

/// Paths of empty `enabledPhases` arrays under one entry, for the `min(1)` refinement.
fn processor_entry_empty_phases(value: &Value, path: &str, out: &mut Vec<String>) {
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

/// Paths of empty `enabledPhases` arrays in a processor graph rooted at `prefix`.
fn processor_graph_empty_phases(graph: &Value, prefix: &str, out: &mut Vec<String>) {
    let entries = graph
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for (index, entry) in entries.enumerate() {
        processor_entry_empty_phases(entry, &format!("{prefix}.steps.{index}"), out);
    }
}

/// zod issues for an `inputProcessors` or `outputProcessors` field, a
/// `conditionalFieldSchema(storedProcessorGraphSchema).optional()`. A type or enum failure
/// anywhere collapses to one `Invalid input`; otherwise each empty `enabledPhases` is reported
/// at its nested path, including inside conditional variants.
fn processor_field_issues(body: &Map<String, Value>, field: &str, issues: &mut Vec<Value>) {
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

/// zod issues for the snapshot config fields of an export or change-request body, in
/// `snapshotConfigSchema` key order.
pub(super) fn snapshot_config_issues(body: &Map<String, Value>) -> Vec<Value> {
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
    issues
}
